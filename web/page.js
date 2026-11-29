// The page around the emulator: loads it with a progress bar, wires the bar's
// buttons, and says so when the emulator has stopped.
'use strict';

// Add ?software to the address to draw with SDL's software renderer, and
// ?touch or ?desktop to choose the page for a touch screen or not, whatever
// the device is.
// ?project= names a .zip of a project to open, and ?resources= one of
// resources to start with.
const query = new URLSearchParams(location.search);
const software = query.has('software');
const touch = query.has('touch') || (!query.has('desktop') && matchMedia('(pointer: coarse)').matches);

// The bundled SoundFont is a file of its own, not a part of the emulator:
// there it would stay in memory twice.
const SOUND_FONT = 'GeneralUser-GS.sf2';
let soundFont = null;

var Module = {
  canvas: document.getElementById('canvas'),
  // The Simple UI needs no keyboard or mouse.
  arguments: touch ? ['--simple-ui'] : [],
  preRun: [
    module => { if (software) module.ENV.SDL_RENDER_DRIVER = 'software'; },
    module => {
      const stored = sbFiles.mount(module);
      const address = query.get('resources');
      if (!address) return;
      // The emulator reads its resources as it starts.
      module.addRunDependency('sb-resources');
      stored.then(() => linkedResources(module, address))
        .catch(error => { resourcesNote = 'The resources of the link were not loaded: ' + error.message; })
        .finally(() => module.removeRunDependency('sb-resources'));
    },
    module => {
      // The emulator reads the file and removes it: crates/sb-sdl/src/audio.rs.
      if (soundFont) module.FS.writeFile('/tmp/' + SOUND_FONT, soundFont);
      soundFont = null;
    },
  ],
  print: text => console.log(text),
  printErr: text => console.warn(text),
  onRuntimeInitialized: () => {
    const project = query.get('project');
    if (project) loadPackage(project);
    else cover.hidden = true;
  },
  onAbort: what => stopped('The emulator stopped' + (what ? ': ' + what : '.')),
  onExit: () => stopped('The emulator ended.'),
};

const cover = document.getElementById('cover');

// What became of the resources that the address names, for the Files panel.
let resourcesNote = '';
// A .zip of resources may unpack to this much.
const RESOURCES_LIMIT = 256 << 20;
// The Files panel's choice to use the link's resources ahead of the
// user's own, kept for later visits.
const LINK_FIRST = 'sb-link-resources-first';
// The address that the kept link's resources came from.
const RESOURCES_FROM = 'sb-resources-from';

// The resources of the .zip at `address` (`?resources=`) are kept apart
// from the user's own and never replace them. A browser with resources of
// its own uses those, unless the Files panel's choice or `resources-first`
// in the address puts the link's first; then each file comes from the link
// where it has one, and from the user's own otherwise.
async function linkedResources(module, address) {
  const { FS, ENV } = module;
  const mine = sbFiles.hasFiles(FS, sbFiles.RESOURCES);
  const first = query.has('resources-first') || localStorage.getItem(LINK_FIRST) === '1';
  if (mine && !first) {
    resourcesNote = 'This link names resources. Your own are used.';
    return;
  }
  if (localStorage.getItem(RESOURCES_FROM) !== address || !sbFiles.hasFiles(FS, sbFiles.LINKED)) {
    document.getElementById('cover-text').textContent = 'Fetching the resources...';
    const response = await fetch(new URL(address, location.href));
    if (!response.ok) throw new Error(response.status + ' ' + response.statusText);
    await sbFiles.keepLinked(module, await response.arrayBuffer(), RESOURCES_LIMIT);
    try { localStorage.setItem(RESOURCES_FROM, address); } catch { /* private browsing */ }
  }
  // Read by crates/sb-sdl/src/web.rs.
  ENV.SB_WEB_RESOURCES = sbFiles.mergeLinked(FS);
  resourcesNote = mine ? "The link's resources are used ahead of your own." : "The link's resources are used.";
}

// Fetches the project that the address names, behind the cover. The
// emulator runs under it, and shows either its question about the project
// or, when that fails, itself.
async function loadPackage(address) {
  const progress = document.getElementById('cover-progress');
  const text = document.getElementById('cover-text');
  const dismiss = document.getElementById('cover-dismiss');
  text.textContent = 'Fetching the project...';
  progress.removeAttribute('value');
  try {
    await sbPage.openPackage(address, done => { progress.value = done; });
    cover.hidden = true;
  } catch (error) {
    text.textContent = 'The project could not be opened. ' + error.message;
    progress.hidden = true;
    dismiss.hidden = false;
    dismiss.onclick = () => {
      cover.hidden = true;
      Module.canvas.focus();
    };
  }
}

// Covers the frozen screen. The files are still there to back up.
function stopped(why) {
  document.getElementById('cover-text').textContent =
    why + ' Files saved before this are kept; the Files button can still save a backup.';
  document.getElementById('cover-progress').hidden = true;
  document.getElementById('cover-dismiss').hidden = true;
  document.getElementById('cover-restart').hidden = false;
  cover.hidden = false;
}

addEventListener('unhandledrejection', event => {
  if (event.reason instanceof WebAssembly.RuntimeError) stopped('The emulator stopped: ' + event.reason.message);
});
addEventListener('error', event => {
  if (event.error instanceof WebAssembly.RuntimeError) stopped('The emulator stopped: ' + event.error.message);
});

// What the emulator asks of the page in place of the system's file dialogs
// (crates/sb-sdl/src/web.rs): choosing files, and downloading what it
// wrote.
const sbPage = (() => {
  const TEMP = '/tmp/sb-page';
  // Files that a setting names, so they must outlast a restart.
  const KEPT = sbFiles.DATA + '/chosen';
  const find = id => document.getElementById(id);
  const chooser = find('chooser');
  const input = find('chooser-input');
  const status = find('chooser-status');
  // The request being answered: { id, kind, accept }.
  let asked = null;

  function close() {
    chooser.hidden = true;
    asked = null;
    Module.canvas.focus();
  }

  function cancel() {
    if (asked) Module._sb_web_canceled(asked.id);
    close();
  }

  // Shows the chooser. A page may open the browser's file window only from
  // a click, so the buttons here open it, not the emulator's request.
  function pick(id, kind, accept, title) {
    if (asked) cancel();
    asked = { id, kind, accept };
    find('chooser-title').textContent = title;
    find('chooser-file').hidden = kind === 'folder';
    find('chooser-folder').hidden = kind !== 'folder' || !('webkitdirectory' in input);
    find('chooser-zip').hidden = kind !== 'folder';
    status.textContent = '';
    chooser.hidden = false;
  }

  function open(accept, folder) {
    input.accept = accept;
    input.webkitdirectory = folder;
    input.click();
  }

  function write(FS, folder, parts, data) {
    FS.mkdirTree([folder, ...parts.slice(0, -1)].join('/'));
    FS.writeFile([folder, ...parts].join('/'), data);
  }

  // Puts the chosen files into the emulator's file system and returns the
  // path that answers the request.
  async function take(files) {
    const { FS } = Module;
    const bytes = async file => new Uint8Array(await file.arrayBuffer());
    if (asked.kind !== 'folder') {
      const parts = sbFiles.plainParts(files[0].name);
      if (!parts || parts.length !== 1) throw new Error('That file has a name this page cannot use.');
      const folder = asked.kind === 'kept' ? KEPT : `${TEMP}/in-${asked.id}`;
      write(FS, folder, parts, await bytes(files[0]));
      return folder + '/' + parts[0];
    }
    const root = `${TEMP}/in-${asked.id}`;
    if (input.webkitdirectory) {
      const entries = [];
      for (const file of files) entries.push({ name: file.webkitRelativePath, data: await bytes(file) });
      return unpack(FS, root, entries);
    }
    return unpack(FS, root, inFolder(await sbFiles.unzip(await files[0].arrayBuffer()), files[0].name));
  }

  // The entries of a .zip named `zipName`, all under one folder. A .zip of
  // the files alone, without their folder, gets a folder of its own name.
  function inFolder(entries, zipName) {
    const tops = new Set(entries.map(entry => entry.name.split('/')[0]));
    if (tops.size === 1 && entries.every(entry => entry.name.includes('/'))) return entries;
    const name = zipName.replace(/\.zip$/i, '');
    if (!sbFiles.plainParts(name) || name.includes('/')) throw new Error('That file has a name this page cannot use.');
    return entries.map(entry => ({ name: name + '/' + entry.name, data: entry.data }));
  }

  // Writes a folder's files under `root` and returns the folder's path.
  function unpack(FS, root, entries) {
    let top = null;
    for (const { name, data } of entries) {
      const parts = sbFiles.plainParts(name);
      if (!parts || parts.length < 2) continue;
      write(FS, root, parts, data);
      top = parts[0];
    }
    if (!top) throw new Error('There are no files in it.');
    return root + '/' + top;
  }

  input.onchange = async () => {
    const files = [...input.files];
    input.value = '';
    if (!asked || files.length === 0) return;
    status.textContent = 'Reading...';
    try {
      const { id } = asked;
      const path = await take(files);
      close();
      Module.ccall('sb_web_picked', null, ['number', 'string'], [id, path]);
    } catch (error) {
      status.textContent = error.message;
    }
  };
  find('chooser-file').onclick = () => open(asked.accept, false);
  find('chooser-folder').onclick = () => open('', true);
  find('chooser-zip').onclick = () => open('.zip,application/zip', false);
  find('chooser-cancel').onclick = cancel;

  function remove(FS, path) {
    if (FS.isDir(FS.stat(path).mode)) {
      for (const name of FS.readdir(path)) {
        if (name !== '.' && name !== '..') remove(FS, path + '/' + name);
      }
      FS.rmdir(path);
    } else {
      FS.unlink(path);
    }
  }

  // Downloads the file at `path`, or the files under the folder there as a
  // .zip, under `name`, and removes it.
  function download(path, name) {
    const { FS } = Module;
    if (!FS.analyzePath(path).exists) return;
    if (FS.isDir(FS.stat(path).mode)) {
      const files = sbFiles.collect(FS, path, '', []);
      if (files.length > 0) sbFiles.download(sbFiles.zip(files), name);
    } else {
      sbFiles.download(new Blob([FS.readFile(path)]), name);
    }
    remove(FS, path);
  }

  // A project's files may be 50 MiB, as the emulator also checks.
  const PACKAGE_LIMIT = 50 << 20;

  // Fetches the .zip of a project that the page's address names, unpacks
  // it and hands the folder to the emulator, which asks what to do with
  // it. `progress` gets how far the download is, from 0 to 1.
  async function openPackage(address, progress) {
    const url = new URL(address, location.href);
    if (url.protocol !== 'http:' && url.protocol !== 'https:') throw new Error('The address is not a web address.');
    let response;
    try {
      response = await fetch(url, { credentials: 'omit' });
    } catch {
      // A browser does not say which.
      throw new Error('The site did not answer, or does not let other pages fetch its files. '
        + 'Download the file yourself and use Import in the Projects window.');
    }
    if (!response.ok) throw new Error(`The site answered ${response.status} ${response.statusText}.`);
    const total = Number(response.headers.get('Content-Length')) || 0;
    const reader = response.body.getReader();
    const chunks = [];
    let got = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      got += value.length;
      // Packed, it cannot be larger than its files unpacked.
      if (got > PACKAGE_LIMIT) {
        reader.cancel();
        throw new Error('The file is larger than 50 MiB.');
      }
      chunks.push(value);
      if (total) progress(got / total);
    }
    const entries = await sbFiles.unzip(await new Blob(chunks).arrayBuffer(), PACKAGE_LIMIT);
    const name = decodeURIComponent(url.pathname.split('/').pop() || 'PROJECT');
    const path = unpack(Module.FS, `${TEMP}/link`, inFolder(entries, name));
    if (!Module._sb_web_package) throw new Error('This build of the emulator cannot open a project from a link.');
    Module.ccall('sb_web_package', null, ['string', 'string'], [path, url.href]);
  }

  return { pick, download, openPackage };
})();

// A key press as SDL hears it from the keyboard.
function press(key, keyCode) {
  for (const type of ['keydown', 'keyup']) {
    window.dispatchEvent(new KeyboardEvent(type, { key, code: key, keyCode, which: keyCode, bubbles: true }));
  }
}

function wireBar() {
  for (const button of document.querySelectorAll('#bar button, #files-panel button, #stage button')) {
    // The canvas keeps the keyboard.
    button.addEventListener('mousedown', event => event.preventDefault());
    button.tabIndex = -1;
  }
  for (const button of document.querySelectorAll('#bar [data-key]')) {
    button.onclick = () => press(button.dataset.key, Number(button.dataset.code));
  }
  document.getElementById('settings').onclick = () => Module._sb_web_settings();
  const restart = () => location.reload();
  document.getElementById('restart').onclick = () => {
    if (confirm('Restart the emulator? A program that is not saved is lost.')) restart();
  };
  document.getElementById('cover-restart').onclick = restart;
  const fullscreen = document.getElementById('fullscreen');
  // The whole page on a touch screen, to keep the controller.
  const whole = touch ? document.documentElement : Module.canvas;
  fullscreen.hidden = !whole.requestFullscreen;
  fullscreen.onclick = () => {
    if (document.fullscreenElement) document.exitFullscreen();
    else whole.requestFullscreen();
  };
  document.getElementById('pause-menu').onclick = () => {
    press('F8', 119);
    document.body.classList.remove('menu');
  };
  if (touch) {
    document.body.classList.add('touch');
    // Safari zooms on two taps and opens a menu on a long press whatever the
    // style sheet says, outside the form fields.
    document.addEventListener('contextmenu', event => event.preventDefault());
    document.addEventListener('dblclick', event => event.preventDefault());
    for (const type of ['gesturestart', 'gesturechange']) {
      document.addEventListener(type, event => event.preventDefault());
    }
    let lifted = 0;
    document.addEventListener('touchend', event => {
      if (event.target.closest('button, input')) return;
      if (event.timeStamp - lifted < 350) event.preventDefault();
      lifted = event.timeStamp;
    }, { passive: false });
    sbPad.wire(document.getElementById('pad'));
    document.getElementById('pad-menu').onclick = () => document.body.classList.toggle('menu');
    // Out of the way of a program that takes touches itself. The choice is
    // kept for the next visit.
    const showPad = shown => {
      document.body.classList.toggle('nopad', !shown);
      try { localStorage.setItem('sb-pad', shown ? '1' : '0'); } catch { /* private browsing */ }
    };
    document.getElementById('pad-toggle').onclick = () => showPad(document.body.classList.contains('nopad'));
    showPad(localStorage.getItem('sb-pad') !== '0');
  }
  // SDL sizes the canvas's pixels when the window's size changes, and a
  // canvas that goes fullscreen or fills the window changes size without
  // that.
  const resized = () => window.dispatchEvent(new Event('resize'));
  document.addEventListener('fullscreenchange', resized);
  const fill = document.getElementById('fill');
  const setFill = on => {
    document.body.classList.toggle('fill', on);
    fill.textContent = on ? 'Unhide UI' : 'Hide UI';
    resized();
  };
  fill.onclick = () => {
    const on = !document.body.classList.contains('fill');
    localStorage.setItem('sb-fill', on ? '1' : '');
    setFill(on);
  };
  setFill(!touch && localStorage.getItem('sb-fill') === '1');
  // The bar stays up while the Files panel hangs from it.
  const panel = document.getElementById('files-panel');
  new MutationObserver(() => {
    document.getElementById('bar').classList.toggle('held', panel.classList.contains('open'));
  }).observe(panel, { attributes: true, attributeFilter: ['class'] });
  sbFiles.panel(Module, document.getElementById('files-toggle'), document.getElementById('files-panel'));
  if (query.get('resources')) {
    const first = document.getElementById('files-link-first');
    document.getElementById('files-link').hidden = false;
    first.checked = query.has('resources-first') || localStorage.getItem(LINK_FIRST) === '1';
    first.disabled = query.has('resources-first');
    document.getElementById('files-toggle').addEventListener('click', () => {
      document.getElementById('files-link-text').textContent = resourcesNote;
    });
    // The emulator reads its resources as it starts.
    first.onchange = () => {
      try { localStorage.setItem(LINK_FIRST, first.checked ? '1' : '0'); } catch { /* private browsing */ }
      location.reload();
    };
  }
}

// Fetches the emulator and its SoundFont with a progress bar, then starts
// the emulator.
async function load() {
  const progress = document.getElementById('cover-progress');
  const sizes = {};
  const fetched = async name => {
    const response = await fetch(name);
    if (!response.ok) throw new Error(name + ': ' + response.status + ' ' + response.statusText);
    sizes[name] = [0, Number(response.headers.get('Content-Length')) || 0];
    const reader = response.body.getReader();
    const chunks = [];
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      sizes[name][0] += value.length;
      const all = Object.values(sizes);
      // Once every file has said how large it is.
      if (all.length === 2 && all.every(size => size[1])) {
        progress.value = all.reduce((sum, size) => sum + size[0], 0) / all.reduce((sum, size) => sum + size[1], 0);
      }
    }
    return new Blob(chunks).arrayBuffer();
  };
  try {
    // Without its SoundFont the emulator still starts, with no music.
    const font = fetched(SOUND_FONT).then(
      bytes => { soundFont = new Uint8Array(bytes); },
      error => { sizes[SOUND_FONT] = [1, 1]; console.warn('no SoundFont: ' + error.message); },
    );
    // The page compiles the file itself to let go of it afterwards: Emscripten
    // keeps a file it is handed for as long as the page lives.
    let file = await fetched('smilebasic.wasm');
    await font;
    Module.instantiateWasm = (imports, started) => {
      WebAssembly.instantiate(file, imports).then(
        made => started(made.instance, made.module),
        error => stopped('The emulator could not be started: ' + error.message),
      );
      file = null;
      return {};
    };
    progress.removeAttribute('value');
    const script = document.createElement('script');
    script.src = 'smilebasic.js';
    script.onerror = () => stopped('The emulator could not be loaded.');
    document.body.appendChild(script);
  } catch (error) {
    stopped('The emulator could not be loaded: ' + error.message);
  }
}

// A browser plays no sound until the page is touched or a key is pressed.
// SDL starts its sound on the first touchstart only, and Safari on an iPhone
// or iPad does not take the start of a touch for that: it wants the end of
// one, and wants it again after the page has been in the background.
function wakeSound() {
  const sound = Module.SDL3 && Module.SDL3.audioContext;
  if (sound && sound.state !== 'running') sound.resume().catch(() => {});
}
for (const type of ['touchend', 'pointerup', 'click', 'keydown']) {
  document.addEventListener(type, wakeSound, true);
}

if (touch) sbPad.install();
wireBar();
Module.canvas.focus();
load();
