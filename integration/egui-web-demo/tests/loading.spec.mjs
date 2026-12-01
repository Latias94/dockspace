import { test, expect } from '@playwright/test';

const status = page => page.locator('#demo-status');
const loading = page => page.locator('#demo-loading');
const progress = page => page.getByRole('progressbar', { name: 'Workbench startup progress' });
const shimmer = page => page.locator('.demo-progress-shimmer');
const darkMode = page => page.locator('#dockspace-canvas').evaluate(canvas =>
  JSON.parse(canvas.dataset.dockspaceState ?? 'null')?.darkMode);

const installDemoFrameGate = page => page.addInitScript(() => {
  const requestFrame = window.requestAnimationFrame.bind(window);
  const cancelFrame = window.cancelAnimationFrame.bind(window);
  const held = new Map();
  let holding = false;
  let nextId = -1;
  window.requestAnimationFrame = callback => {
    if (!holding) return requestFrame(callback);
    const id = nextId--;
    held.set(id, callback);
    return id;
  };
  window.cancelAnimationFrame = id => {
    if (!held.delete(id) && id >= 0) cancelFrame(id);
  };
  const flush = time => {
    for (const [id, callback] of [...held]) {
      if (held.delete(id)) callback(time);
    }
  };
  window.demoFrames = {
    hold: () => { holding = true; },
    pending: () => held.size,
    flush: () => flush(performance.now()),
    resume: () => requestFrame(time => {
      holding = false;
      flush(time);
    }),
  };
});

test('a pending download shows its stage and offers a retry when it takes longer', async ({ page }) => {
  let resume;
  const pending = new Promise(resolve => { resume = resolve; });
  await page.route('**/egui_web_demo_bg.wasm', async route => {
    await pending;
    await route.continue();
  });
  await page.emulateMedia({ colorScheme: 'light' });
  await page.clock.install();
  try {
    await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
    await expect(loading(page)).toHaveAttribute('data-phase', 'download');
    await expect(progress(page)).toHaveAttribute('value', '0');
    await expect(page.locator('body')).toHaveAttribute('data-theme', 'light');
    await expect(page.locator('.demo-stage')).toHaveCSS('background-color', 'rgb(248, 248, 248)');
    await expect(status(page)).toContainText('Downloading Wasm');
    await expect(page.getByRole('button', { name: 'Retry loading' })).toBeHidden();
    await page.clock.fastForward(15_000);
    await expect(page.locator('#demo-loading-hint')).toContainText('taking longer');
    await expect(page.getByRole('button', { name: 'Retry loading' })).toBeVisible();
  } finally {
    resume();
  }
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
  await expect(page.locator('.demo-stage')).toHaveAttribute('aria-busy', 'false');
  await expect.poll(() => darkMode(page)).toBe(false);
});

test('streamed download progress uses decoded Wasm bytes rather than compressed content length', async ({ page }) => {
  await page.addInitScript(() => {
    const fetch = window.fetch.bind(window);
    window.fetch = async (...args) => {
      const response = await fetch(...args);
      if (!response.url.endsWith('/egui_web_demo_bg.wasm')) return response;
      const bytes = new Uint8Array(await response.arrayBuffer());
      let offset = 0;
      const body = new ReadableStream({
        start(controller) {
          window.nextWasmChunk = () => {
            const end = Math.min(bytes.length, offset + Math.ceil(bytes.length / 4));
            controller.enqueue(bytes.subarray(offset, end));
            offset = end;
          };
          window.finishWasmDownload = () => controller.close();
        },
      });
      return new Response(body, {
        headers: {
          'content-type': 'application/wasm',
          'content-encoding': 'br',
          'content-length': String(Math.floor(bytes.length / 5)),
        },
      });
    };
  });
  await page.goto('demo/egui/', { waitUntil: 'domcontentloaded' });
  await expect.poll(() => page.evaluate(() => typeof window.nextWasmChunk)).toBe('function');
  for (const expected of [18, 37, 56, 75]) {
    await page.evaluate(() => window.nextWasmChunk());
    await expect(progress(page)).toHaveAttribute('value', String(expected));
    await expect(page.locator('#demo-loading-percent')).toHaveText(`${expected}%`);
  }
  await expect(page.locator('#demo-loading-detail')).toContainText('MiB');
  await expect(loading(page)).toHaveAttribute('data-phase', 'download');
  await expect(shimmer(page)).toBeHidden();
  await expect(status(page)).toHaveAttribute('data-state', 'loading');
  await page.evaluate(() => window.finishWasmDownload());
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
});

test('a complete download remains visibly compiling until compilation finishes', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'no-preference' });
  await page.addInitScript(() => {
    const compile = WebAssembly.compileStreaming.bind(WebAssembly);
    WebAssembly.compileStreaming = async (...args) => {
      const module = await compile(...args);
      await new Promise(resolve => { window.finishWasmCompilation = resolve; });
      return module;
    };
  });
  await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
  await expect(loading(page)).toHaveAttribute('data-phase', 'compile');
  await expect(progress(page)).not.toHaveAttribute('value');
  await expect(page.locator('#demo-loading-percent')).toHaveText('');
  await expect(shimmer(page)).toBeVisible();
  await expect(shimmer(page)).toHaveCSS('animation-name', 'demo-progress-sweep');
  await expect(page.locator('body')).toHaveAttribute('data-theme', 'dark');
  await expect(page.locator('.demo-stage')).toHaveCSS('background-color', 'rgb(27, 27, 27)');
  await expect(status(page)).toContainText('Compiling Wasm');
  await expect(loading(page)).toBeVisible();
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
  await expect(shimmer(page)).toHaveCSS('animation-name', 'none');
  await expect.poll(() => page.evaluate(() => typeof window.finishWasmCompilation)).toBe('function');
  await page.evaluate(() => window.finishWasmCompilation());
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
  await expect.poll(() => darkMode(page)).toBe(true);
});

test('graphics startup stays visible until the first frame is presented', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.clock.install();
  await page.addInitScript(() => {
    const requestFrame = window.requestAnimationFrame.bind(window);
    const frames = [];
    window.requestAnimationFrame = callback => {
      frames.push(callback);
      return frames.length;
    };
    window.startDemoFrames = () => {
      window.requestAnimationFrame = requestFrame;
      for (const callback of frames) requestFrame(callback);
    };
  });
  await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
  await expect(loading(page)).toHaveAttribute('data-phase', 'graphics');
  await expect(progress(page)).not.toHaveAttribute('value');
  await expect(shimmer(page)).toBeVisible();
  await expect(shimmer(page)).toHaveCSS('animation-name', 'demo-progress-sweep');
  await expect(page.locator('#demo-loading-phase')).toContainText('graphics');
  await expect(loading(page)).toBeVisible();
  const webgl = page.getByRole('link', { name: 'Try WebGL2' });
  await expect(webgl).toBeHidden();
  await page.clock.fastForward(15_000);
  await expect(webgl).toBeVisible();
  await expect(webgl).toHaveAttribute('href', /\?test=1&renderer=webgl$/);
  await page.evaluate(() => window.startDemoFrames());
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
});

test('a stalled WebGPU request falls back to WebGL2 and ignores late completion', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'gpu', {
      value: {
        requestAdapter: () => new Promise(resolve => { window.finishWebGpuRequest = resolve; }),
      },
    });
    window.graphicsContexts = [];
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...args) {
      window.graphicsContexts.push(type);
      return getContext.call(this, type, ...args);
    };
  });
  await page.clock.install();
  await page.goto('demo/egui/', { waitUntil: 'domcontentloaded' });
  await expect.poll(() => page.evaluate(() => typeof window.finishWebGpuRequest)).toBe('function');
  await page.clock.fastForward(6_000);
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
  const contexts = await page.evaluate(() => window.graphicsContexts);
  expect(contexts).toContain('webgl2');
  expect(contexts).not.toContain('webgpu');
  await page.evaluate(() => window.finishWebGpuRequest(null));
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  expect(errors).toEqual([]);
});

test('a software fallback WebGPU adapter falls back to WebGL2 without claiming the canvas', async ({ page }) => {
  const errors = [];
  const warnings = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => {
    if (message.type() === 'warning') warnings.push(message.text());
  });
  await page.addInitScript(() => {
    window.webGpuAdapterOptions = [];
    window.webGpuDeviceRequests = 0;
    window.graphicsContexts = [];
    document.addEventListener('DOMContentLoaded', () => {
      const initial = document.getElementById('dockspace-canvas');
      if (initial) initial.__initialCanvas = true;
    });
    Object.defineProperty(navigator, 'gpu', {
      value: {
        getPreferredCanvasFormat: () => 'bgra8unorm',
        requestAdapter: async options => {
          window.webGpuAdapterOptions.push(options ?? {});
          return {
            features: new Set(),
            limits: {},
            info: {
              vendor: 'google',
              architecture: 'swiftshader',
              device: '',
              description: '',
              isFallbackAdapter: true,
            },
            requestDevice: async () => {
              window.webGpuDeviceRequests += 1;
              throw new Error('Software fallback WebGPU adapter must not request a device');
            },
          };
        },
      },
    });
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...args) {
      window.graphicsContexts.push(type);
      return getContext.call(this, type, ...args);
    };
  });
  await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
  await expect(status(page)).toHaveAttribute('data-state', 'ready', { timeout: 15_000 });
  await expect(loading(page)).toBeHidden();
  const result = await page.evaluate(() => ({
    adapterOptions: window.webGpuAdapterOptions,
    deviceRequests: window.webGpuDeviceRequests,
    contexts: window.graphicsContexts,
    stillInitialCanvas: Boolean(document.getElementById('dockspace-canvas')?.__initialCanvas),
    stateAttr: Boolean(document.getElementById('dockspace-canvas')?.getAttribute('data-dockspace-state')),
  }));
  expect(result.adapterOptions).toHaveLength(1);
  expect(Boolean(result.adapterOptions[0]?.forceFallbackAdapter)).toBe(false);
  expect(result.deviceRequests).toBe(0);
  expect(result.contexts).toContain('webgl2');
  expect(result.contexts).not.toContain('webgpu');
  expect(result.stillInitialCanvas).toBe(true);
  expect(result.stateAttr).toBe(true);
  expect(warnings.some(text => text.includes('software fallback adapter'))).toBe(true);
  expect(errors).toEqual([]);
});

async function mockWebGpuFirstFrameFailure(page, afterUpload) {
  await page.addInitScript(({ afterUpload }) => {
    window.graphicsContexts = [];
    window.webgpuConfigureAttempts = 0;
    window.webgpuTextureUploads = [];
    window.webgpuPostUploadFailure = false;
    window.webglTextureUploads = [];
    const getParameter = WebGL2RenderingContext.prototype.getParameter;
    WebGL2RenderingContext.prototype.getParameter = function (parameter) {
      if (afterUpload && this.canvas.id === 'dockspace-canvas' && parameter === this.MAX_TEXTURE_SIZE) {
        return 4096;
      }
      return getParameter.call(this, parameter);
    };
    const texSubImage2D = WebGL2RenderingContext.prototype.texSubImage2D;
    WebGL2RenderingContext.prototype.texSubImage2D = function (...args) {
      const [, , x, y, width, height] = args;
      if (this.canvas.id === 'dockspace-canvas' && args.length >= 9) {
        window.webglTextureUploads.push({ x, y, width, height });
      }
      return texSubImage2D.apply(this, args);
    };
    document.addEventListener('DOMContentLoaded', () => {
      const initial = document.getElementById('dockspace-canvas');
      if (initial) initial.__initialCanvas = true;
    });
    const limits = {
      maxTextureDimension1D: 8192,
      maxTextureDimension2D: 8192,
      maxTextureDimension3D: 2048,
      maxTextureArrayLayers: 256,
      maxBindGroups: 4,
      maxBindGroupsPlusVertexBuffers: 24,
      maxBindingsPerBindGroup: 1000,
      maxDynamicUniformBuffersPerPipelineLayout: 8,
      maxDynamicStorageBuffersPerPipelineLayout: 4,
      maxSampledTexturesPerShaderStage: 16,
      maxSamplersPerShaderStage: 16,
      maxStorageBuffersPerShaderStage: 8,
      maxStorageTexturesPerShaderStage: 4,
      maxUniformBuffersPerShaderStage: 12,
      maxUniformBufferBindingSize: 65536,
      maxStorageBufferBindingSize: 134217728,
      minUniformBufferOffsetAlignment: 256,
      minStorageBufferOffsetAlignment: 256,
      maxVertexBuffers: 8,
      maxBufferSize: 268435456,
      maxVertexAttributes: 16,
      maxVertexBufferArrayStride: 2048,
      maxInterStageShaderVariables: 16,
      maxColorAttachments: 8,
      maxColorAttachmentBytesPerSample: 32,
      maxComputeWorkgroupStorageSize: 16384,
      maxComputeInvocationsPerWorkgroup: 256,
      maxComputeWorkgroupSizeX: 256,
      maxComputeWorkgroupSizeY: 256,
      maxComputeWorkgroupSizeZ: 64,
      maxComputeWorkgroupsPerDimension: 65535,
    };
    const fakeQueue = {
      writeBuffer() {},
      writeTexture(_target, _data, _layout, extent) {
        window.webgpuTextureUploads.push(extent.width);
      },
      submit() {
        if (afterUpload && window.webgpuTextureUploads.length && !window.webgpuPostUploadFailure) {
          window.webgpuPostUploadFailure = true;
          fakeDevice.onuncapturederror({ error: new GPUValidationError('Simulated failure after atlas upload') });
        }
      },
      onSubmittedWorkDone: async () => {},
    };
    const fakeDevice = {
      features: new Set(),
      limits,
      queue: fakeQueue,
      lost: new Promise(() => {}),
      destroy() {},
      pushErrorScope() {},
      popErrorScope: async () => null,
      createShaderModule: () => ({}),
      createBindGroupLayout: () => ({}),
      createPipelineLayout: () => ({}),
      createRenderPipeline: () => ({}),
      createSampler: () => ({}),
      createBindGroup: () => ({}),
      createTexture: () => ({ createView: () => ({}), destroy() {} }),
      createBuffer: desc => {
        const buf = new ArrayBuffer(Math.max(256, Number(desc?.size ?? 256)));
        return {
          size: buf.byteLength,
          usage: desc.usage,
          getMappedRange: () => buf,
          unmap() {},
          destroy() {},
        };
      },
      createCommandEncoder: descriptor => ({
        label: descriptor?.label ?? '',
        beginRenderPass: () => ({
          setPipeline() {},
          setBindGroup() {},
          setVertexBuffer() {},
          setIndexBuffer() {},
          setViewport() {},
          setScissorRect() {},
          drawIndexed() {},
          end() {},
        }),
        finish: () => ({}),
      }),
    };
    Object.defineProperty(navigator, 'gpu', {
      value: {
        getPreferredCanvasFormat: () => 'bgra8unorm',
        requestAdapter: async () => ({
          features: new Set(),
          limits,
          info: { vendor: 'mock', architecture: 'mock', device: 'mock', description: 'mock' },
          requestDevice: async () => fakeDevice,
        }),
      },
    });
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...args) {
      window.graphicsContexts.push(type);
      if (type === 'webgpu') {
        this.__claimedWebGpu = true;
        return {
          configure() {
            window.webgpuConfigureAttempts += 1;
            if (!afterUpload) throw new DOMException('Simulated WebGPU canvas configure failure');
          },
          unconfigure() {},
          getCurrentTexture() {
            return { createView: () => ({}), destroy() {} };
          },
        };
      }
      if (type === 'webgl2' && this.__claimedWebGpu) {
        // Mirror HTML Canvas spec: once claimed by WebGPU, WebGL2 must return null.
        return null;
      }
      return getContext.call(this, type, ...args);
    };
  }, { afterUpload });
}

test('a WebGPU first-frame surface failure replaces the canvas and falls back to WebGL2', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await mockWebGpuFirstFrameFailure(page, false);
  await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
  await expect(status(page)).toHaveAttribute('data-state', 'ready', { timeout: 15_000 });
  await expect(loading(page)).toBeHidden();
  const result = await page.evaluate(() => ({
    contexts: window.graphicsContexts,
    configureAttempts: window.webgpuConfigureAttempts,
    textureUploads: window.webglTextureUploads,
    stillInitialCanvas: Boolean(document.getElementById('dockspace-canvas')?.__initialCanvas),
    stateAttr: Boolean(document.getElementById('dockspace-canvas')?.getAttribute('data-dockspace-state')),
  }));
  expect(result.contexts).toContain('webgpu');
  expect(result.contexts).toContain('webgl2');
  expect(result.configureAttempts).toBeGreaterThanOrEqual(3);
  expect(result.stillInitialCanvas).toBe(false);
  expect(result.stateAttr).toBe(true);
  expect(result.textureUploads.some(({ x, y, width, height }) =>
    x === 0 && y === 0 && width >= 1024 && height >= 32)).toBe(true);
  expect(errors).toEqual([]);
});

test('WebGL2 replays the resized font atlas after a late WebGPU first-frame failure', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => {
    if (message.type() === 'error' && !message.text().includes('Simulated failure after atlas upload')) {
      errors.push(message.text());
    }
  });
  await mockWebGpuFirstFrameFailure(page, true);
  await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
  await expect(status(page)).toHaveAttribute('data-state', 'ready', { timeout: 15_000 });
  const result = await page.evaluate(() => ({
    failedAfterUpload: window.webgpuPostUploadFailure,
    oldWidths: window.webgpuTextureUploads,
    newUploads: window.webglTextureUploads,
  }));
  expect(result.failedAfterUpload).toBe(true);
  expect(result.oldWidths).toContain(8192);
  expect(result.newUploads.some(({ x, y, width, height }) =>
    x === 0 && y === 0 && width === 4096 && height >= 32)).toBe(true);
  expect(errors, 'renderer-ready resource access must never upload the old WebGPU atlas to WebGL2').toEqual([]);
});

test('an unhandled async rejection during graphics startup shows a readable error', async ({ page }) => {
  await page.addInitScript(() => {
    window.requestAnimationFrame = () => 1;
  });
  await page.goto('demo/egui/', { waitUntil: 'domcontentloaded' });
  await expect(loading(page)).toHaveAttribute('data-phase', 'graphics');
  await page.evaluate(() => {
    Promise.reject(new Error('Simulated asynchronous GPU failure'));
  });
  await expect(status(page)).toHaveAttribute('data-state', 'error');
  await expect(loading(page)).toHaveAttribute('data-phase', 'error');
  await expect(page.locator('#demo-loading-detail')).toContainText('Simulated asynchronous GPU failure');
  await expect(page.getByRole('button', { name: 'Retry loading' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Try WebGL2' })).toBeVisible();
});

test('hidden tabs defer the slow startup warning until visible', async ({ page }) => {
  await page.clock.install();
  await page.addInitScript(() => {
    let hidden = true;
    Object.defineProperty(document, 'hidden', {
      configurable: true,
      get: () => hidden,
    });
    window.revealTab = () => {
      hidden = false;
      document.dispatchEvent(new Event('visibilitychange'));
    };
    window.requestAnimationFrame = () => 1;
  });
  await page.goto('demo/egui/', { waitUntil: 'domcontentloaded' });
  await expect(loading(page)).toHaveAttribute('data-phase', 'graphics');
  await page.clock.fastForward(20_000);
  await expect(page.locator('#demo-loading-hint')).toBeHidden();
  await expect(page.getByRole('link', { name: 'Try WebGL2' })).toBeHidden();
  await page.evaluate(() => window.revealTab());
  await page.clock.fastForward(15_000);
  await expect(page.locator('#demo-loading-hint')).toBeVisible();
  await expect(page.getByRole('link', { name: 'Try WebGL2' })).toBeVisible();
});

test('non-secure contexts skip WebGPU and start directly on WebGL2', async ({ page }) => {
  await page.addInitScript(() => {
    window.webGpuRequests = 0;
    Object.defineProperty(window, 'isSecureContext', {
      configurable: true,
      get: () => false,
    });
    Object.defineProperty(navigator, 'gpu', {
      value: {
        requestAdapter: () => {
          window.webGpuRequests += 1;
          return new Promise(() => {});
        },
      },
    });
  });
  await page.goto('demo/egui/', { waitUntil: 'domcontentloaded' });
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  expect(await page.evaluate(() => window.webGpuRequests)).toBe(0);
});

test('a WebGPU device loss before first frame replaces the canvas and falls back to WebGL2', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => {
    window.graphicsContexts = [];
    document.addEventListener('DOMContentLoaded', () => {
      const initial = document.getElementById('dockspace-canvas');
      if (initial) initial.__initialCanvas = true;
    });
    const limits = {
      maxTextureDimension1D: 8192,
      maxTextureDimension2D: 8192,
      maxTextureDimension3D: 2048,
      maxTextureArrayLayers: 256,
      maxBindGroups: 4,
      maxBindGroupsPlusVertexBuffers: 24,
      maxBindingsPerBindGroup: 1000,
      maxDynamicUniformBuffersPerPipelineLayout: 8,
      maxDynamicStorageBuffersPerPipelineLayout: 4,
      maxSampledTexturesPerShaderStage: 16,
      maxSamplersPerShaderStage: 16,
      maxStorageBuffersPerShaderStage: 8,
      maxStorageTexturesPerShaderStage: 4,
      maxUniformBuffersPerShaderStage: 12,
      maxUniformBufferBindingSize: 65536,
      maxStorageBufferBindingSize: 134217728,
      minUniformBufferOffsetAlignment: 256,
      minStorageBufferOffsetAlignment: 256,
      maxVertexBuffers: 8,
      maxBufferSize: 268435456,
      maxVertexAttributes: 16,
      maxVertexBufferArrayStride: 2048,
      maxInterStageShaderVariables: 16,
      maxColorAttachments: 8,
      maxColorAttachmentBytesPerSample: 32,
      maxComputeWorkgroupStorageSize: 16384,
      maxComputeInvocationsPerWorkgroup: 256,
      maxComputeWorkgroupSizeX: 256,
      maxComputeWorkgroupSizeY: 256,
      maxComputeWorkgroupSizeZ: 64,
      maxComputeWorkgroupsPerDimension: 65535,
    };
    const fakeQueue = {
      writeBuffer() {},
      writeTexture() {},
      submit() {},
      onSubmittedWorkDone: async () => {},
    };
    const fakeDevice = {
      features: new Set(),
      limits,
      queue: fakeQueue,
      lost: Promise.resolve({ reason: 'unknown', message: 'Simulated WebGPU device reset' }),
      destroy() {},
      pushErrorScope() {},
      popErrorScope: async () => null,
      createShaderModule: () => ({}),
      createBindGroupLayout: () => ({}),
      createPipelineLayout: () => ({}),
      createRenderPipeline: () => ({}),
      createSampler: () => ({}),
      createBindGroup: () => ({}),
      createTexture: () => ({ createView: () => ({}), destroy() {} }),
      createBuffer: desc => {
        const buf = new ArrayBuffer(Math.max(256, Number(desc?.size ?? 256)));
        return {
          getMappedRange: () => buf,
          unmap() {},
          destroy() {},
        };
      },
      createCommandEncoder: () => ({
        beginRenderPass: () => ({
          setPipeline() {},
          setBindGroup() {},
          setVertexBuffer() {},
          setIndexBuffer() {},
          setViewport() {},
          setScissorRect() {},
          drawIndexed() {},
          end() {},
        }),
        finish: () => ({}),
      }),
    };
    Object.defineProperty(navigator, 'gpu', {
      value: {
        getPreferredCanvasFormat: () => 'bgra8unorm',
        requestAdapter: async () => ({
          features: new Set(),
          limits,
          info: { vendor: 'mock', architecture: 'mock', device: 'mock', description: 'mock' },
          requestDevice: async () => fakeDevice,
        }),
      },
    });
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...args) {
      window.graphicsContexts.push(type);
      if (type === 'webgpu') {
        this.__claimedWebGpu = true;
        return {
          configure() {},
          unconfigure() {},
          getCurrentTexture() {
            return { createView: () => ({}) };
          },
        };
      }
      if (type === 'webgl2' && this.__claimedWebGpu) return null;
      return getContext.call(this, type, ...args);
    };
  });
  await page.goto('demo/egui/?test=1', { waitUntil: 'domcontentloaded' });
  await expect(status(page)).toHaveAttribute('data-state', 'ready', { timeout: 15_000 });
  await expect(loading(page)).toBeHidden();
  const result = await page.evaluate(() => ({
    contexts: window.graphicsContexts,
    stillInitialCanvas: Boolean(document.getElementById('dockspace-canvas')?.__initialCanvas),
    stateAttr: Boolean(document.getElementById('dockspace-canvas')?.getAttribute('data-dockspace-state')),
  }));
  expect(result.contexts).toContain('webgpu');
  expect(result.contexts).toContain('webgl2');
  expect(result.stillInitialCanvas).toBe(false);
  expect(result.stateAttr).toBe(true);
  expect(errors).toEqual([]);
});

test('WebGL2 loss during initialization waits for restoration on the same canvas', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => {
    // Lose the real context during its first acquisition, and deliver the native
    // notification to the host only after startup had a chance to see the loss itself.
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...args) {
      const gl = getContext.call(this, type, ...args);
      if (gl && type === 'webgl2' && this.id === 'dockspace-canvas' && !window.demoContextLoss) {
        this.addEventListener('webglcontextlost', event => {
          if (!event.isTrusted) return;
          event.preventDefault();
          event.stopImmediatePropagation();
          window.withheldContextLoss = true;
        }, true);
        const extension = gl.getExtension('WEBGL_lose_context');
        window.demoContextLoss = { element: this, gl, extension };
        extension.loseContext();
      }
      return gl;
    };
  });
  await page.goto('demo/egui/?renderer=webgl&test=1');
  const canvas = page.locator('#dockspace-canvas');
  await expect.poll(() => page.evaluate(() => window.withheldContextLoss)).toBe(true);
  expect(await page.evaluate(() => window.demoContextLoss.gl.isContextLost())).toBe(true);
  await expect(status(page)).toHaveAttribute('data-state', 'recovering');
  await expect(loading(page)).toBeVisible();
  await expect(canvas).not.toHaveAttribute('data-dockspace-state');

  await page.evaluate(() => {
    const { element } = window.demoContextLoss;
    element.dispatchEvent(new WebGLContextEvent('webglcontextlost', { cancelable: true }));
    element.dispatchEvent(new WebGLContextEvent('webglcontextrestored'));
  });
  await expect(status(page)).toHaveAttribute('data-state', 'recovering');
  expect(await page.evaluate(() => window.demoContextLoss.gl.isContextLost())).toBe(true);
  await page.evaluate(() => window.demoContextLoss.extension.restoreContext());
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(page.locator('.demo-stage')).toHaveAttribute('aria-busy', 'false');
  await expect(loading(page)).toBeHidden();
  expect(await canvas.evaluate(element => element === window.demoContextLoss.element)).toBe(true);
  expect(errors).toEqual([]);
});

test('WebGL2 loss before the queued first redraw does not submit a frame', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await installDemoFrameGate(page);
  await page.addInitScript(() => {
    // Begin holding redraws at renderer initialization, before the first redraw is requested.
    const info = console.info.bind(console);
    console.info = (...args) => {
      if (args[0] === 'Dockspace renderer initialized: WebGL2' && !window.demoContextLoss) {
        const element = document.getElementById('dockspace-canvas');
        const gl = element.getContext('webgl2');
        window.demoContextLoss = { element, gl, extension: gl.getExtension('WEBGL_lose_context') };
        window.demoFrames.hold();
      }
      info(...args);
    };
  });
  await page.goto('demo/egui/?renderer=webgl&test=1');
  const canvas = page.locator('#dockspace-canvas');
  await expect.poll(() => page.evaluate(() => window.demoFrames.pending())).toBeGreaterThan(0);
  await expect(canvas).not.toHaveAttribute('data-dockspace-state');

  const redraw = await page.evaluate(() => {
    const { element, gl, extension } = window.demoContextLoss;
    extension.loseContext();
    const lost = gl.isContextLost();
    // Run the queued attempt in this task, ahead of the canvas notification.
    let error = null;
    try { window.demoFrames.flush(); } catch (failure) { error = String(failure); }
    return { lost, error, painted: element.hasAttribute('data-dockspace-state') };
  });
  expect(redraw).toEqual({ lost: true, error: null, painted: false });
  await expect(status(page)).toHaveAttribute('data-state', 'recovering');
  await expect(loading(page)).toBeVisible();
  await expect(page.locator('.demo-stage')).toHaveAttribute('aria-busy', 'true');

  await page.evaluate(() => {
    window.demoFrames.resume();
    window.demoContextLoss.extension.restoreContext();
  });
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(canvas).toHaveAttribute('data-dockspace-state', /"frames":/);
  expect(await canvas.evaluate(element => element === window.demoContextLoss.element)).toBe(true);
  expect(errors).toEqual([]);
});

test('WebGL2 context restoration replays textures and keeps the workbench interactive', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await installDemoFrameGate(page);
  await page.addInitScript(() => {
    window.fontAtlasUploads = 0;
    const texSubImage2D = WebGL2RenderingContext.prototype.texSubImage2D;
    WebGL2RenderingContext.prototype.texSubImage2D = function (...args) {
      const [, , x, y, width, height] = args;
      if (this.canvas.id === 'dockspace-canvas' && args.length >= 9
          && x === 0 && y === 0 && width >= 1024 && height >= 32) {
        window.fontAtlasUploads += 1;
      }
      return texSubImage2D.apply(this, args);
    };
  });
  await page.goto('demo/egui/?renderer=webgl&test=1');
  const canvas = page.locator('#dockspace-canvas');
  const snapshot = () => canvas.evaluate(element => JSON.parse(element.dataset.dockspaceState));
  const typeIntoEditor = async text => {
    const point = await canvas.evaluate(element => {
      const { editorRect: [left, top, right, bottom], pixelsPerPoint } = JSON.parse(element.dataset.dockspaceState);
      const box = element.getBoundingClientRect();
      return {
        x: box.x + (left + right) / 2 * pixelsPerPoint * box.width / element.width,
        y: box.y + (top + bottom) / 2 * pixelsPerPoint * box.height / element.height,
      };
    });
    // Focus can survive recovery, so the focus bit alone cannot acknowledge this click.
    await page.mouse.move(point.x, point.y);
    await page.mouse.down();
    await expect.poll(async () => (await snapshot()).input.primaryDown).toBe(true);
    await page.mouse.up();
    await expect.poll(async () => {
      const { editorFocused, input } = await snapshot();
      return editorFocused && !input.primaryDown;
    }).toBe(true);
    const previous = (await snapshot()).editorText;
    await page.keyboard.type(text);
    await expect.poll(async () => {
      const actual = (await snapshot()).editorText;
      return actual.includes(text) ? actual.replace(text, '') : null;
    }).toBe(previous);
  };
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
  await typeIntoEditor('// before graphics recovery');
  const before = await snapshot();
  expect(before.rendererReady).toBe(1);
  const uploadsBefore = await page.evaluate(() => window.fontAtlasUploads);
  expect(uploadsBefore).toBeGreaterThan(0);

  await canvas.evaluate(element => {
    const gl = element.getContext('webgl2');
    const extension = gl.getExtension('WEBGL_lose_context');
    window.demoContextLoss = { element, gl, extension };
    extension.loseContext();
  });
  await expect(status(page)).toHaveAttribute('data-state', 'recovering');
  await expect(status(page)).toContainText('waiting for browser to restore');
  await expect(page.locator('.demo-stage')).toHaveAttribute('aria-busy', 'true');
  expect(await page.evaluate(() => window.demoContextLoss.gl.isContextLost())).toBe(true);
  await expect(page.getByRole('button', { name: 'Retry loading' })).toBeHidden();
  await expect(page.getByRole('textbox', { name: 'Diagnostics' })).toBeHidden();
  const lostFrames = (await snapshot()).frames;
  const lostUploads = await page.evaluate(() => window.fontAtlasUploads);

  await page.evaluate(() => {
    window.demoFrames.hold();
    window.demoContextLoss.extension.restoreContext();
  });
  await expect.poll(() => page.evaluate(() => window.demoContextLoss.gl.isContextLost())).toBe(false);
  await expect.poll(() => page.evaluate(() => window.demoFrames.pending())).toBeGreaterThan(0);
  await expect(status(page)).toHaveAttribute('data-state', 'recovering');
  await expect(page.locator('.demo-stage')).toHaveAttribute('aria-busy', 'true');
  expect((await snapshot()).frames).toBe(lostFrames);
  expect((await snapshot()).rendererReady).toBe(1);
  expect(await page.evaluate(() => window.fontAtlasUploads)).toBe(lostUploads);
  await page.evaluate(() => window.demoFrames.resume());
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
  await expect(page.locator('.demo-stage')).toHaveAttribute('aria-busy', 'false');
  await expect.poll(async () => (await snapshot()).frames).toBeGreaterThan(lostFrames);
  expect((await snapshot()).rendererReady).toBe(2);
  expect(await canvas.evaluate(element => element === window.demoContextLoss.element)).toBe(true);
  expect(await page.evaluate(() => window.demoContextLoss.gl.isContextLost())).toBe(false);
  expect(await page.evaluate(() => window.fontAtlasUploads)).toBeGreaterThan(lostUploads);
  expect((await snapshot()).editorText).toBe(before.editorText);
  await canvas.evaluate(element => {
    element.dispatchEvent(new WebGLContextEvent('webglcontextlost', { cancelable: true }));
  });
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await typeIntoEditor('// after graphics recovery');
  expect(errors).toEqual([]);
});

test('explicit WebGL2 startup bypasses WebGPU requests', async ({ page }) => {
  await page.addInitScript(() => {
    window.webGpuRequests = 0;
    Object.defineProperty(navigator, 'gpu', {
      value: {
        requestAdapter: () => {
          window.webGpuRequests += 1;
          return new Promise(() => {});
        },
      },
    });
  });
  await page.goto('demo/egui/?renderer=webgl', { waitUntil: 'domcontentloaded' });
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  expect(await page.evaluate(() => window.webGpuRequests)).toBe(0);
});

test('failed automatic graphics startup can copy diagnostics and retry with WebGL2', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'gpu', {
      value: { requestAdapter: async () => null },
    });
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async text => { window.copiedDiagnostics = text; } },
    });
    const forcingWebgl = new URLSearchParams(location.search).get('renderer') === 'webgl';
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, ...args) {
      return type === 'webgl2' && !forcingWebgl ? null : getContext.call(this, type, ...args);
    };
  });
  await page.goto('demo/egui/?test=1#workbench');
  await expect(status(page)).toHaveAttribute('data-state', 'error');
  await expect(loading(page)).toHaveAttribute('data-phase', 'error');
  await expect(page.locator('#demo-loading-detail')).toContainText('The demo stopped:');
  const diagnostics = page.getByRole('textbox', { name: 'Diagnostics' });
  await expect(diagnostics).toHaveValue(/Stage: graphics\nRenderer selection: Automatic/);
  await expect(diagnostics).toHaveValue(/The demo stopped:/);
  await page.getByRole('button', { name: 'Copy diagnostics' }).click();
  await expect(page.locator('#demo-copy-status')).toHaveText('Diagnostics copied.');
  expect(await page.evaluate(() => window.copiedDiagnostics)).toBe(await diagnostics.inputValue());
  await expect(page.getByRole('button', { name: 'Retry loading' })).toBeVisible();
  const webgl = page.getByRole('link', { name: 'Try WebGL2' });
  await expect(webgl).toHaveAttribute('href', /\?test=1&renderer=webgl#workbench$/);
  await webgl.click();
  await expect(page).toHaveURL(/\?test=1&renderer=webgl#workbench$/);
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(diagnostics).toBeHidden();
});

test('HTTP failures are readable and retrying starts a fresh successful load', async ({ page }) => {
  let requests = 0;
  await page.route('**/egui_web_demo_bg.wasm', route => {
    requests += 1;
    return requests === 1
      ? route.fulfill({ status: 503, contentType: 'text/plain', body: 'Unavailable' })
      : route.continue();
  });
  await page.goto('demo/egui/');
  await expect(status(page)).toHaveAttribute('data-state', 'error');
  await expect(loading(page)).toBeVisible();
  await expect(page.locator('#demo-loading-detail')).toContainText('HTTP 503');
  await expect(page.getByRole('textbox', { name: 'Diagnostics' })).toHaveValue(/HTTP 503/);
  await expect(page.getByRole('link', { name: 'Try WebGL2' })).toBeVisible();
  await page.getByRole('button', { name: 'Retry loading' }).click();
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
  await expect(loading(page)).toBeHidden();
  expect(requests).toBe(2);
});

test('unknown download sizes stay indeterminate and browsers without streaming compilation can start', async ({ page }) => {
  await page.addInitScript(() => { WebAssembly.compileStreaming = undefined; });
  await page.route('**/demo/egui/', async route => {
    const response = await route.fetch();
    const body = (await response.text()).replace(/name="dockspace-wasm-bytes" content="\d+"/, 'name="dockspace-wasm-bytes" content=""');
    await route.fulfill({ response, body });
  });
  let resume;
  const pending = new Promise(resolve => { resume = resolve; });
  await page.route('**/egui_web_demo_bg.wasm', async route => {
    await pending;
    await route.continue();
  });
  try {
    await page.goto('demo/egui/', { waitUntil: 'domcontentloaded' });
    await expect(loading(page)).toHaveAttribute('data-phase', 'download');
    await expect(progress(page)).not.toHaveAttribute('value');
    await expect(page.locator('#demo-loading-percent')).toHaveText('');
  } finally {
    resume();
  }
  await expect(status(page)).toHaveAttribute('data-state', 'ready');
});

for (const resource of ['loading.js', 'pkg/egui_web_demo.js', 'pkg/egui_web_demo_bg.wasm']) {
  test(`stale ${resource} from a previous deployment cannot mix with the current runtime`, async ({ page }) => {
    let staleRequests = 0;
    await page.route(`**/demo/egui/${resource}`, route => {
      staleRequests += 1;
      return route.fulfill({ contentType: 'text/javascript', body: 'throw new Error("Stale runtime from a previous deployment");' });
    });
    await page.goto('demo/egui/?renderer=webgl');
    await expect(status(page)).toHaveAttribute('data-state', 'ready', { timeout: 20_000 });
    expect(staleRequests).toBe(0);
  });
}

test('launcher failures in WebGL2 mode offer selectable diagnostics and reload controls', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: undefined });
  });
  await page.route('**/loading*.js', route => route.abort('failed'));
  await page.goto('demo/egui/?renderer=webgl#workbench');
  await expect(status(page)).toHaveAttribute('data-state', 'error');
  await expect(loading(page)).toHaveAttribute('data-phase', 'error');
  await expect(page.locator('#demo-loading-detail')).toContainText('could not start');
  await expect(page.getByRole('button', { name: 'Retry loading' })).toBeVisible();
  const webgl = page.getByRole('link', { name: 'Retry WebGL2' });
  await expect(webgl).toHaveAttribute('href', /\?renderer=webgl#workbench$/);
  const diagnostics = page.getByRole('textbox', { name: 'Diagnostics' });
  await expect(diagnostics).toHaveValue(/Stage: bootstrap\nRenderer selection: WebGL2/);
  await page.getByRole('button', { name: 'Copy diagnostics' }).click();
  await expect(diagnostics).toBeFocused();
  expect(await diagnostics.evaluate(node => node.value.slice(node.selectionStart, node.selectionEnd)))
    .toBe(await diagnostics.inputValue());
  const reload = page.waitForRequest(request => request.isNavigationRequest());
  await webgl.click();
  await reload;
  await expect(status(page)).toHaveAttribute('data-state', 'error');
});
