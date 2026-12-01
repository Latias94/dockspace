const status = document.getElementById('demo-status');
const stage = document.getElementById('demo-stage');
const loading = document.getElementById('demo-loading');
const phaseLabel = document.getElementById('demo-loading-phase');
const detail = document.getElementById('demo-loading-detail');
const percent = document.getElementById('demo-loading-percent');
const progress = document.getElementById('demo-loading-progress');
const hint = document.getElementById('demo-loading-hint');
const retry = document.getElementById('demo-retry');
const webgl = document.getElementById('demo-webgl');
const fullscreen = document.getElementById('demo-fullscreen');
const fullscreenControls = document.getElementById('demo-fullscreen-controls');
const exitFullscreen = document.getElementById('demo-fullscreen-exit');
const build = document.querySelector('meta[name="dockspace-build"]').content;
const pkg = new URL(`./pkg/${build}/`, import.meta.url);
const usingWebgl = new URLSearchParams(window.location.search).get('renderer') === 'webgl';

if (document.fullscreenEnabled && typeof stage.requestFullscreen === 'function') {
  fullscreen.hidden = false;
  fullscreen.addEventListener('click', () => {
    stage.requestFullscreen().catch(error => console.error('Fullscreen could not be opened.', error));
  });
  exitFullscreen.addEventListener('click', () => {
    document.exitFullscreen().catch(error => console.error('Fullscreen could not be closed.', error));
  });
  document.addEventListener('fullscreenchange', () => {
    const active = document.fullscreenElement === stage;
    fullscreenControls.hidden = !active;
    if (active) {
      exitFullscreen.before(status);
      const target = loading.hidden ? document.getElementById('dockspace-canvas') : exitFullscreen;
      target.focus({ preventScroll: true });
    } else if (fullscreenControls.contains(status)) {
      fullscreen.before(status);
      fullscreen.focus({ preventScroll: true });
    }
  });
}

let slowTimer;
let suspendedStatus;

stage.addEventListener('webglcontextlost', event => {
  if (event.target.id !== 'dockspace-canvas' || suspendedStatus || status.dataset.state === 'error') return;
  suspendedStatus = {
    state: status.dataset.state,
    message: status.textContent,
    detail: detail.textContent,
  };
  clearTimeout(slowTimer);
  status.textContent = 'Graphics context lost — waiting for browser to restore…';
  status.dataset.state = 'recovering';
  if (!loading.hidden) detail.textContent = status.textContent;
  hint.hidden = true;
  retry.hidden = true;
  webgl.hidden = true;
  stage.setAttribute('aria-busy', 'true');
}, true);

stage.addEventListener('webglcontextrestored', event => {
  if (event.target.id !== 'dockspace-canvas' || !suspendedStatus) return;
  const previous = suspendedStatus;
  suspendedStatus = undefined;
  if (status.dataset.state !== 'recovering') return;
  status.textContent = previous.message;
  status.dataset.state = previous.state;
  detail.textContent = previous.detail;
  if (previous.state === 'loading') scheduleSlowHint(loading.dataset.phase);
}, true);

function isSettled() {
  return status.dataset.state === 'ready' || status.dataset.state === 'error';
}

function scheduleSlowHint(phase) {
  clearTimeout(slowTimer);
  if (isSettled() || document.hidden) return;
  slowTimer = setTimeout(() => {
    if (isSettled() || document.hidden) return;
    hint.textContent = phase === 'graphics'
      ? 'Graphics startup is taking longer than usual. Try WebGL2, or check graphics acceleration in your browser settings.'
      : phase === 'download' || phase === 'bootstrap'
      ? 'This is taking longer than usual. Check your connection, or try loading again.'
      : 'This is taking longer than usual. You can keep waiting, or try loading again.';
    hint.hidden = false;
    retry.hidden = false;
    webgl.hidden = phase !== 'graphics' || usingWebgl;
  }, 15_000);
}

function onVisibilityChange() {
  if (isSettled() || suspendedStatus) return;
  if (document.hidden) {
    clearTimeout(slowTimer);
  } else if (hint.hidden) {
    scheduleSlowHint(loading.dataset.phase);
  }
}

document.addEventListener('visibilitychange', onVisibilityChange);

function describeError(error) {
  if (error instanceof Error && error.message) return error.message;
  if (typeof error === 'string' && error) return error;
  return String(error ?? 'Unknown error');
}

function failStartup(error) {
  if (isSettled()) return;
  status.textContent = `The workbench could not start: ${describeError(error)}`;
  status.dataset.state = 'error';
  observeStatus();
}

function onStartupError(event) {
  if (isSettled()) return;
  failStartup(event.error ?? event.message ?? 'Unexpected browser error');
}

function onStartupRejection(event) {
  if (isSettled()) return;
  failStartup(event.reason ?? 'Unhandled promise rejection');
}

window.addEventListener('error', onStartupError);
window.addEventListener('unhandledrejection', onStartupRejection);

function cleanupStartupListeners() {
  document.removeEventListener('visibilitychange', onVisibilityChange);
  window.removeEventListener('error', onStartupError);
  window.removeEventListener('unhandledrejection', onStartupRejection);
}

function setPhase(phase, label, description) {
  if (isSettled()) return;
  loading.dataset.phase = phase;
  phaseLabel.textContent = label;
  status.textContent = label;
  detail.textContent = description;
  progress.removeAttribute('value');
  percent.textContent = '';
  hint.hidden = true;
  retry.hidden = true;
  webgl.hidden = true;
  for (const step of loading.querySelectorAll('[data-step]')) {
    if (step.dataset.step === phase) step.setAttribute('aria-current', 'step');
    else step.removeAttribute('aria-current');
  }
  scheduleSlowHint(phase);
}

function observeStatus() {
  if (!isSettled()) return;
  clearTimeout(slowTimer);
  cleanupStartupListeners();
  if (status.dataset.state === 'ready') {
    loading.hidden = true;
    stage.setAttribute('aria-busy', 'false');
  }
}

new MutationObserver(observeStatus).observe(status, {
  attributes: true,
  attributeFilter: ['data-state'],
});

const size = bytes => `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
const downloadShare = 75;

async function compileWasm() {
  // Fetch delivers decoded bytes; compressed Content-Length is not their total.
  const expected = Number(document.querySelector('meta[name="dockspace-wasm-bytes"]').content);
  let received = 0;
  const updateProgress = () => {
    if (isSettled()) return;
    if (expected > 0) {
      const value = Math.min(downloadShare, Math.floor(received / expected * downloadShare));
      progress.value = value;
      percent.textContent = `${value}%`;
    }
    detail.textContent = expected > 0
      ? `${size(received)} / ${size(expected)} of Wasm received (uncompressed)`
      : `${size(received)} of Wasm received (uncompressed)`;
  };
  const downloadComplete = () => {
    setPhase('compile', 'Compiling Wasm…', `${size(received)} downloaded. Preparing the app for your browser.`);
  };

  setPhase('download', 'Downloading Wasm…', 'Connecting to the demo download…');
  updateProgress();
  const response = await fetch(new URL('egui_web_demo_bg.wasm', pkg));
  if (!response.ok) throw new Error(`Wasm download failed (HTTP ${response.status}). Please try again.`);
  if (!response.body) {
    const bytes = await response.arrayBuffer();
    received = bytes.byteLength;
    downloadComplete();
    return WebAssembly.compile(bytes);
  }
  const stream = response.body.pipeThrough(new TransformStream({
    transform(chunk, controller) {
      received += chunk.byteLength;
      updateProgress();
      controller.enqueue(chunk);
    },
    flush: downloadComplete,
  }));
  const monitored = new Response(stream, { headers: { 'Content-Type': 'application/wasm' } });
  if (typeof WebAssembly.compileStreaming === 'function') {
    return WebAssembly.compileStreaming(monitored);
  }
  return WebAssembly.compile(await monitored.arrayBuffer());
}

try {
  setPhase('bootstrap', 'Preparing the workbench…', 'Loading the app launcher…');
  if (typeof WebAssembly === 'undefined') throw new Error('This browser does not support WebAssembly. Please use a current browser.');
  const [{ default: init }, module] = await Promise.all([
    import(new URL('egui_web_demo.js', pkg)),
    compileWasm(),
  ]);
  if (!isSettled()) {
    setPhase('graphics', 'Initializing graphics…', 'Wasm is ready. Starting the renderer and drawing the first frame.');
    await init({ module_or_path: module });
    observeStatus();
  }
} catch (error) {
  failStartup(error);
  console.error(error);
}
