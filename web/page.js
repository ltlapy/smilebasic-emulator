// The page around the emulator: loads it with a progress bar, wires the bar's
// buttons, and says so when the emulator has stopped.
'use strict';

// Add ?software to the address to draw with SDL's software renderer.
const software = new URLSearchParams(location.search).has('software');

var Module = {
  canvas: document.getElementById('canvas'),
  preRun: [
    module => { if (software) module.ENV.SDL_RENDER_DRIVER = 'software'; },
    module => sbFiles.mount(module),
  ],
  print: text => console.log(text),
  printErr: text => console.warn(text),
  onRuntimeInitialized: () => { cover.hidden = true; },
  onAbort: what => stopped('The emulator stopped' + (what ? ': ' + what : '.')),
  onExit: () => stopped('The emulator ended.'),
};

const cover = document.getElementById('cover');

// Covers the frozen screen. The files are still there to back up.
function stopped(why) {
  document.getElementById('cover-text').textContent =
    why + ' Files saved before this are kept; the Files button can still save a backup.';
  document.getElementById('cover-progress').hidden = true;
  document.getElementById('cover-restart').hidden = false;
  cover.hidden = false;
}

addEventListener('unhandledrejection', event => {
  if (event.reason instanceof WebAssembly.RuntimeError) stopped('The emulator stopped: ' + event.reason.message);
});
addEventListener('error', event => {
  if (event.error instanceof WebAssembly.RuntimeError) stopped('The emulator stopped: ' + event.error.message);
});

// A key press as SDL hears it from the keyboard.
function press(key, keyCode) {
  for (const type of ['keydown', 'keyup']) {
    window.dispatchEvent(new KeyboardEvent(type, { key, code: key, keyCode, which: keyCode, bubbles: true }));
  }
}

function wireBar() {
  for (const button of document.querySelectorAll('#bar button, #files-panel button, #cover button')) {
    // The canvas keeps the keyboard.
    button.addEventListener('mousedown', event => event.preventDefault());
    button.tabIndex = -1;
  }
  for (const button of document.querySelectorAll('#bar [data-key]')) {
    button.onclick = () => press(button.dataset.key, Number(button.dataset.code));
  }
  const restart = () => location.reload();
  document.getElementById('restart').onclick = () => {
    if (confirm('Restart the emulator? A program that is not saved is lost.')) restart();
  };
  document.getElementById('cover-restart').onclick = restart;
  document.getElementById('fullscreen').onclick = () => {
    if (document.fullscreenElement) document.exitFullscreen();
    else Module.canvas.requestFullscreen();
  };
  // SDL sizes the canvas's pixels when the window's size changes, and a
  // canvas that goes fullscreen or fills the window changes size without
  // that.
  const resized = () => window.dispatchEvent(new Event('resize'));
  document.addEventListener('fullscreenchange', resized);
  const fill = document.getElementById('fill');
  const setFill = on => {
    document.body.classList.toggle('fill', on);
    fill.textContent = on ? 'Show smaller' : 'Fill window';
    resized();
  };
  fill.onclick = () => {
    const on = !document.body.classList.contains('fill');
    localStorage.setItem('sb-fill', on ? '1' : '');
    setFill(on);
  };
  setFill(localStorage.getItem('sb-fill') === '1');
  // The bar stays up while the Files panel hangs from it.
  const panel = document.getElementById('files-panel');
  new MutationObserver(() => {
    document.getElementById('bar').classList.toggle('held', panel.classList.contains('open'));
  }).observe(panel, { attributes: true, attributeFilter: ['class'] });
  sbFiles.panel(Module, document.getElementById('files-toggle'), document.getElementById('files-panel'));
}

// Fetches the emulator with a progress bar, then starts it.
async function load() {
  const progress = document.getElementById('cover-progress');
  try {
    const response = await fetch('smilebasic.wasm');
    if (!response.ok) throw new Error(response.status + ' ' + response.statusText);
    const total = Number(response.headers.get('Content-Length')) || 0;
    const reader = response.body.getReader();
    const chunks = [];
    let got = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      got += value.length;
      if (total) progress.value = got / total;
    }
    Module.wasmBinary = await new Blob(chunks).arrayBuffer();
    progress.removeAttribute('value');
    const script = document.createElement('script');
    script.src = 'smilebasic.js';
    script.onerror = () => stopped('The emulator could not be loaded.');
    document.body.appendChild(script);
  } catch (error) {
    stopped('The emulator could not be loaded: ' + error.message);
  }
}

wireBar();
Module.canvas.focus();
load();
