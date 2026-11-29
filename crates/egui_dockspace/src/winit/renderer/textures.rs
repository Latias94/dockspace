use std::{collections::HashMap, sync::Arc};

use egui::{ImageData, TextureId, TexturesDelta, epaint::ImageDelta};
use egui_wgpu::{Renderer, wgpu};

use super::log_gpu_diagnostic;

#[derive(Default)]
pub(super) struct Textures {
    pub(super) pending_textures: TexturesDelta,
    // A new format needs complete textures even if egui only emits patches now.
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

    pub(super) fn ensure_renderer(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderers: &mut HashMap<wgpu::TextureFormat, Renderer>,
        format: wgpu::TextureFormat,
    ) {
        renderers.entry(format).or_insert_with(|| {
            let mut renderer = Renderer::new(device, format, egui_wgpu::RendererOptions::default());
            for (&id, image) in &self.live {
                renderer.update_texture(device, queue, id, image);
            }
            renderer
        });
    }

    pub(super) fn upload_pending(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderers: &mut HashMap<wgpu::TextureFormat, Renderer>,
    ) {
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
                for renderer in renderers.values_mut() {
                    renderer.update_texture(device, queue, id, &update);
                }
                if update.is_whole() {
                    self.live.insert(id, update);
                }
            }
        }
    }

    pub(super) fn free_pending(&mut self, renderers: &mut HashMap<wgpu::TextureFormat, Renderer>) {
        for id in self.pending_textures.free.drain() {
            self.live.remove(&id);
            for renderer in renderers.values_mut() {
                renderer.free_texture(&id);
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

fn patch_image(image: &mut ImageDelta, patch: &ImageDelta, [x, y]: [usize; 2]) -> bool {
    let ImageData::Color(full_image) = &mut image.image;
    let ImageData::Color(patch_image) = &patch.image;
    let [width, height] = full_image.size;
    let [patch_width, patch_height] = patch_image.size;
    if patch_width == 0
        || patch_height == 0
        || x.saturating_add(patch_width) > width
        || y.saturating_add(patch_height) > height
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
