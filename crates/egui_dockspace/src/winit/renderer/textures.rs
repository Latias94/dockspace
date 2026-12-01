use std::{collections::HashMap, sync::Arc};

use egui::{ImageData, TextureId, TexturesDelta, epaint::ImageDelta};
use egui_wgpu::{Renderer, wgpu};

use super::log_gpu_diagnostic;

pub(super) struct FormatRenderer {
    pub(super) renderer: Renderer,
    live_synced: bool,
}

impl FormatRenderer {
    pub(super) fn get_or_create<'a>(
        renderers: &'a mut HashMap<wgpu::TextureFormat, Self>,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        options: egui_wgpu::RendererOptions,
    ) -> &'a mut Self {
        renderers.entry(format).or_insert_with(|| Self {
            renderer: Renderer::new(device, format, options),
            live_synced: false,
        })
    }
}

#[derive(Default)]
pub(in crate::winit) struct Textures {
    pub(super) pending_textures: TexturesDelta,
    // A new format or device needs complete textures even if egui only emits patches now.
    live: HashMap<TextureId, ImageDelta>,
}

impl Textures {
    pub(super) fn stage(&mut self, mut delta: TexturesDelta) {
        let pending = &mut self.pending_textures;
        // This output follows the previous output's frees. Discard uploads for
        // those retired textures, retaining only frees that still have a live
        // copy. Keep this output's own frees until after drawing its meshes.
        pending.free.retain(|id| {
            pending.set.remove(id);
            self.live.contains_key(id)
        });
        for (id, updates) in delta.set.drain() {
            for update in updates {
                // Reject malformed uploads before they can replace the pending full image.
                if !is_valid_image(&update.image) {
                    log_gpu_diagnostic(
                        true,
                        &format!("Ignoring malformed egui texture delta: {id:?}"),
                    );
                    continue;
                }
                if update.is_whole() {
                    // A full upload replaces the retired generation.
                    pending.free.remove(&id);
                }
                if !pending.free.contains(&id) {
                    pending.push(id, update);
                }
            }
        }
        pending.free.extend(delta.free.drain());
    }

    pub(super) fn prepare_renderer<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderers: &'a mut HashMap<wgpu::TextureFormat, FormatRenderer>,
        format: wgpu::TextureFormat,
        options: egui_wgpu::RendererOptions,
    ) -> &'a mut Renderer {
        self.upload_pending(|id, update| {
            for entry in renderers.values_mut().filter(|entry| entry.live_synced) {
                entry.renderer.update_texture(device, queue, id, update);
            }
        });
        // Resource hooks may have created this renderer before egui could emit
        // a replacement atlas sized for the current device.
        let entry = FormatRenderer::get_or_create(renderers, device, format, options);
        if !entry.live_synced {
            for (&id, image) in &self.live {
                entry.renderer.update_texture(device, queue, id, image);
            }
            entry.live_synced = true;
        }
        &mut entry.renderer
    }

    pub(super) fn upload_pending(&mut self, mut upload: impl FnMut(TextureId, &ImageDelta)) {
        for (id, updates) in self.pending_textures.set.drain() {
            for update in updates {
                if let Some(offset) = update.pos
                    && !self
                        .live
                        .get_mut(&id)
                        .is_some_and(|image| patch_image(image, &update, offset))
                {
                    log_gpu_diagnostic(
                        true,
                        &format!("Ignoring invalid egui texture patch: {id:?}"),
                    );
                    continue;
                }
                upload(id, &update);
                if update.is_whole() {
                    self.live.insert(id, update);
                }
            }
        }
    }

    pub(super) fn free_pending(
        &mut self,
        renderers: &mut HashMap<wgpu::TextureFormat, FormatRenderer>,
    ) {
        for id in self.pending_textures.free.drain() {
            self.live.remove(&id);
            for entry in renderers.values_mut() {
                entry.renderer.free_texture(&id);
            }
        }
    }
}

impl Drop for Textures {
    fn drop(&mut self) {
        // No future frame will consume the remaining deltas.
        self.pending_textures.clear();
    }
}

fn is_valid_image(image: &ImageData) -> bool {
    let ImageData::Color(image) = image;
    let [width, height] = image.size;
    width != 0
        && height != 0
        && width.checked_mul(height) == Some(image.pixels.len())
        && u32::try_from(width).is_ok_and(|width| width.checked_mul(4).is_some())
        && u32::try_from(height).is_ok()
}

fn patch_image(image: &mut ImageDelta, patch: &ImageDelta, [x, y]: [usize; 2]) -> bool {
    let ImageData::Color(full_image) = &mut image.image;
    let ImageData::Color(patch_image) = &patch.image;
    let [width, height] = full_image.size;
    let [patch_width, patch_height] = patch_image.size;
    if patch_width == 0
        || patch_height == 0
        || x.checked_add(patch_width).is_none_or(|end| end > width)
        || y.checked_add(patch_height).is_none_or(|end| end > height)
    {
        return false;
    }
    let full_image = Arc::make_mut(full_image);
    for (row, pixels) in patch_image.pixels.chunks_exact(patch_width).enumerate() {
        let start = (y + row) * width + x;
        full_image.pixels[start..start + patch_width].copy_from_slice(pixels);
    }
    image.options = patch.options;
    true
}

#[cfg(test)]
mod tests {
    use egui::{Color32, ColorImage, TextureOptions};

    use super::*;

    #[test]
    fn shared_pending_upload_lives_through_its_free_output() {
        let id = TextureId::Managed(1);
        let mut textures = Textures::default();
        let mut upload = TexturesDelta::default();
        upload.push(
            id,
            ImageDelta::full(ColorImage::example(), TextureOptions::NEAREST),
        );
        textures.stage(upload);

        let mut retire = TexturesDelta::default();
        retire.free(id);
        textures.stage(retire);
        // The second output can still draw the texture from the dropped first output.
        assert!(textures.pending_textures.set.contains_key(&id));
        assert!(textures.pending_textures.free.contains(&id));

        textures.stage(TexturesDelta::default());
        assert!(textures.pending_textures.is_empty());
    }

    #[test]
    fn first_frame_fallback_retains_live_images_and_pending_order() {
        let atlas = TextureId::Managed(0);
        let retired = TextureId::Managed(1);
        let queued = TextureId::Managed(2);
        let full =
            |color| ImageDelta::full(ColorImage::filled([2, 1], color), TextureOptions::NEAREST);
        let patch = |color| {
            ImageDelta::partial(
                [1, 0],
                ColorImage::filled([1, 1], color),
                TextureOptions::LINEAR,
            )
        };

        let mut webgpu = Textures::default();
        let mut first = TexturesDelta::default();
        first.push(atlas, full(Color32::RED));
        first.push(retired, full(Color32::BLUE));
        webgpu.stage(first);
        // A late presentation failure can leave fully uploaded CPU images.
        webgpu.upload_pending(|_, _| {});

        let mut dropped = TexturesDelta::default();
        dropped.push(atlas, patch(Color32::GREEN));
        dropped.push(retired, patch(Color32::WHITE));
        dropped.push(queued, full(Color32::BLUE));
        dropped.free(retired);
        webgpu.stage(dropped);

        // Canvas replacement moves the CPU texture state into the fresh renderer.
        let mut webgl = webgpu;
        let mut after_fallback = TexturesDelta::default();
        after_fallback.push(atlas, patch(Color32::WHITE));
        after_fallback.push(queued, patch(Color32::GREEN));
        after_fallback.free(queued);
        webgl.stage(after_fallback);

        assert!(webgl.live[&atlas] == full(Color32::RED));
        assert!(webgl.live[&retired] == full(Color32::BLUE));
        let mut uploads = HashMap::<_, Vec<_>>::new();
        webgl.upload_pending(|id, image| uploads.entry(id).or_default().push(image.clone()));
        assert!(uploads[&atlas] == [patch(Color32::GREEN), patch(Color32::WHITE)]);
        assert!(uploads[&queued] == [full(Color32::BLUE), patch(Color32::GREEN)]);
        assert!(!uploads.contains_key(&retired));
        let ImageData::Color(image) = &webgl.live[&atlas].image;
        assert_eq!(image.pixels, [Color32::RED, Color32::WHITE]);
        assert_eq!(webgl.live[&atlas].options, TextureOptions::LINEAR);
        assert!(webgl.live.contains_key(&queued));

        webgl.free_pending(&mut HashMap::new());
        assert_eq!(webgl.live.len(), 1);
        assert!(webgl.live.contains_key(&atlas));
        assert!(webgl.pending_textures.is_empty());
    }

    #[test]
    fn malformed_texture_deltas_do_not_replace_valid_pending_images() {
        let id = TextureId::Managed(1);
        let mut textures = Textures::default();
        let valid = ImageDelta::full(
            ColorImage::filled([2, 2], Color32::RED),
            TextureOptions::NEAREST,
        );
        let mut initial = TexturesDelta::default();
        initial.push(id, valid.clone());
        textures.stage(initial);

        let mut malformed = ColorImage::filled([2, 2], Color32::GREEN);
        malformed.pixels.pop();
        let mut newer = TexturesDelta::default();
        newer.push(
            id,
            ImageDelta::full(malformed.clone(), TextureOptions::LINEAR),
        );
        newer.push(
            id,
            ImageDelta::partial([0, 0], malformed, TextureOptions::LINEAR),
        );
        newer.push(
            id,
            ImageDelta::partial(
                [0, 0],
                ColorImage::filled([0, 2], Color32::GREEN),
                TextureOptions::LINEAR,
            ),
        );
        textures.stage(newer);

        assert!(
            textures.pending_textures.set[&id].as_slice() == [valid],
            "malformed updates must leave the valid pending upload intact"
        );
    }

    #[test]
    fn patch_keeps_a_complete_texture_for_new_formats() {
        let original = Arc::new(ColorImage::filled([3, 4], Color32::RED));
        let mut full = ImageDelta::full(Arc::clone(&original), TextureOptions::NEAREST);
        let patch = ImageDelta::partial(
            [1, 2],
            ColorImage::filled([2, 2], Color32::GREEN),
            TextureOptions::LINEAR,
        );
        assert!(patch_image(&mut full, &patch, [1, 2]));
        let ImageData::Color(patched) = &full.image;
        assert_eq!(patched.size, [3, 4]);
        assert_eq!(
            &patched.pixels[6..],
            &[
                Color32::RED,
                Color32::GREEN,
                Color32::GREEN,
                Color32::RED,
                Color32::GREEN,
                Color32::GREEN,
            ]
        );
        assert_eq!(full.options, TextureOptions::LINEAR);
        assert_eq!(full.pos, None);
        assert_eq!(original.pixels[7], Color32::RED);
    }
}
