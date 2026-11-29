// The emulator's files in a browser: keeps the data folder in IndexedDB, and
// saves it to and loads it from .zip files.
'use strict';

const sbFiles = (() => {
  // SDL_GetPrefPath("", "smilebasic-emulator") on Emscripten.
  const MOUNT = '/libsdl';
  const DATA = MOUNT + '/smilebasic-emulator';
  // What a .zip may hold, relative to the data folder.
  const FOLDERS = ['projects', 'resources'];
  const FILES = ['settings.txt'];
  const MAX_DEPTH = 8;

  // Mounts IndexedDB at the data folder's parent and holds main() back
  // until its files are read. Writes go back to IndexedDB by themselves.
  // The promise it returns is kept once the files are there.
  function mount(module) {
    const { FS, IDBFS } = module;
    FS.mkdirTree(MOUNT);
    FS.mount(IDBFS, { autoPersist: true }, MOUNT);
    module.addRunDependency('sb-files');
    // A tab that is closed may not get to finish a write it has queued.
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'hidden') FS.syncfs(false, () => {});
    });
    return new Promise(resolve => FS.syncfs(true, error => {
      if (error) console.warn('stored files could not be read:', error);
      resolve();
      module.removeRunDependency('sb-files');
    }));
  }

  function store(FS) {
    return new Promise((resolve, reject) =>
      FS.syncfs(false, error => (error ? reject(error) : resolve())));
  }

  // The parts of a relative path that someone else named, or null when it
  // could lead out of the folder it is written under, or is oddly named.
  function plainParts(name) {
    const parts = name.split('/');
    const plain = part => part !== '' && part !== '.' && part !== '..' && !/[\\\0:]/.test(part);
    return parts.length <= MAX_DEPTH && parts.every(plain) ? parts : null;
  }

  // The parts of a path inside a backup, or null when it must not be
  // written: see `plainParts`, or not one of the data folder's known parts.
  function safeParts(name) {
    const parts = plainParts(name);
    if (!parts) return null;
    if (parts[0] === 'smilebasic-emulator') parts.shift();
    const known = parts.length === 1 ? FILES.includes(parts[0]) : FOLDERS.includes(parts[0]);
    return known ? parts : null;
  }

  const CRC_TABLE = (() => {
    const table = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      table[n] = c;
    }
    return table;
  })();

  function crc32(bytes) {
    let c = 0xffffffff;
    for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  }

  // Unpacks `bytes` into the `size` bytes that the .zip says they hold, and
  // stops when there are more: a small file can unpack into any amount.
  async function inflate(bytes, size) {
    const reader = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('deflate-raw')).getReader();
    const data = new Uint8Array(size);
    let at = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (at + value.length > size) {
        reader.cancel();
        throw new Error('The .zip file is damaged.');
      }
      data.set(value, at);
      at += value.length;
    }
    return data.subarray(0, at);
  }

  // The files of a .zip, as [{ name, data }]. Reads stored and deflated
  // entries; no zip64, no encryption. With `limit`, a .zip whose files hold
  // more bytes than that is refused before any is unpacked.
  async function unzip(buffer, limit = Infinity) {
    const bytes = new Uint8Array(buffer);
    const view = new DataView(buffer);
    const END = 0x06054b50, ENTRY = 0x02014b50, LOCAL = 0x04034b50;
    let end = -1;
    for (let i = bytes.length - 22; i >= Math.max(0, bytes.length - 22 - 0xffff); i--) {
      if (view.getUint32(i, true) === END) { end = i; break; }
    }
    if (end < 0) throw new Error('This is not a .zip file.');
    const count = view.getUint16(end + 10, true);
    let at = view.getUint32(end + 16, true);
    if (count === 0xffff || at === 0xffffffff) throw new Error('This .zip file is too large.');
    const text = new TextDecoder();
    const files = [];
    let total = 0;
    for (let n = 0; n < count; n++) {
      if (at + 46 > bytes.length || view.getUint32(at, true) !== ENTRY) {
        throw new Error('The .zip file is damaged.');
      }
      const flags = view.getUint16(at + 8, true);
      const method = view.getUint16(at + 10, true);
      const packed = view.getUint32(at + 20, true);
      const size = view.getUint32(at + 24, true);
      const nameLength = view.getUint16(at + 28, true);
      const skip = view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
      const local = view.getUint32(at + 42, true);
      const name = text.decode(bytes.subarray(at + 46, at + 46 + nameLength));
      at += 46 + nameLength + skip;
      if (name.endsWith('/')) continue;
      total += size;
      if (total > limit) throw new Error('The files in the .zip are too large.');
      if (flags & 1) throw new Error('The .zip file is encrypted.');
      if (local + 30 > bytes.length || view.getUint32(local, true) !== LOCAL) {
        throw new Error('The .zip file is damaged.');
      }
      const start = local + 30 + view.getUint16(local + 26, true) + view.getUint16(local + 28, true);
      if (start + packed > bytes.length) throw new Error('The .zip file is damaged.');
      const raw = bytes.subarray(start, start + packed);
      let data;
      if (method === 0) data = raw;
      else if (method === 8) data = await inflate(raw, size);
      else throw new Error(`The .zip file packs ${name} in a way this page cannot read.`);
      if (data.length !== size) throw new Error('The .zip file is damaged.');
      files.push({ name, data });
    }
    return files;
  }

  // A .zip of `files` ([{ name, data }]), stored without compression.
  function zip(files) {
    const text = new TextEncoder();
    const parts = [];
    const entries = [];
    let offset = 0;
    for (const { name, data } of files) {
      const encoded = text.encode(name);
      const header = new DataView(new ArrayBuffer(30));
      header.setUint32(0, 0x04034b50, true);
      header.setUint16(4, 20, true);
      header.setUint16(6, 0x0800, true); // The name is UTF-8.
      header.setUint32(14, crc32(data), true);
      header.setUint32(18, data.length, true);
      header.setUint32(22, data.length, true);
      header.setUint16(26, encoded.length, true);
      parts.push(header, encoded, data);
      entries.push({ encoded, header, offset });
      offset += 30 + encoded.length + data.length;
    }
    if (offset > 0xfffffffe || files.length > 0xfffe) throw new Error('The files are too large for one .zip.');
    const directory = offset;
    for (const { encoded, header, offset: local } of entries) {
      const entry = new DataView(new ArrayBuffer(46));
      entry.setUint32(0, 0x02014b50, true);
      entry.setUint16(4, 20, true);
      // Version needed, flags, method, time, date, CRC and sizes, as in the
      // local header.
      new Uint8Array(entry.buffer).set(new Uint8Array(header.buffer, 4, 26), 6);
      entry.setUint32(42, local, true);
      parts.push(entry, encoded);
      offset += 46 + encoded.length;
    }
    const end = new DataView(new ArrayBuffer(22));
    end.setUint32(0, 0x06054b50, true);
    end.setUint16(8, files.length, true);
    end.setUint16(10, files.length, true);
    end.setUint32(12, offset - directory, true);
    end.setUint32(16, directory, true);
    parts.push(end);
    return new Blob(parts, { type: 'application/zip' });
  }

  // Every file under `path` in the emulator's file system, named from
  // `prefix`.
  function collect(FS, path, prefix, into) {
    for (const name of FS.readdir(path)) {
      if (name === '.' || name === '..') continue;
      const full = path + '/' + name;
      if (FS.isDir(FS.stat(full).mode)) collect(FS, full, prefix + name + '/', into);
      else into.push({ name: prefix + name, data: FS.readFile(full) });
    }
    return into;
  }

  // A .zip of the data folder's projects, resources and settings.
  function backup(module) {
    const { FS } = module;
    const files = [];
    for (const folder of FOLDERS) {
      if (FS.analyzePath(DATA + '/' + folder).exists) collect(FS, DATA + '/' + folder, folder + '/', files);
    }
    for (const name of FILES) {
      if (FS.analyzePath(DATA + '/' + name).exists) files.push({ name, data: FS.readFile(DATA + '/' + name) });
    }
    return zip(files);
  }

  // Writes the files of a .zip into the data folder, over files of the same
  // name, and stores them. Returns how many were written and how many were
  // left out because they do not belong there.
  async function restore(module, buffer) {
    const { FS } = module;
    let written = 0, skipped = 0;
    for (const { name, data } of await unzip(buffer)) {
      const parts = safeParts(name);
      if (!parts) { skipped++; continue; }
      FS.mkdirTree([DATA, ...parts.slice(0, -1)].join('/'));
      FS.writeFile([DATA, ...parts].join('/'), data);
      written++;
    }
    if (written === 0) throw new Error('The .zip file has no projects or resources folder.');
    await store(FS);
    return { written, skipped };
  }

  const RESOURCES = DATA + '/resources';
  // Resources that a link named, kept apart from the user's own: neither a
  // backup nor Import ever sees them.
  const LINKED = DATA + '/linked-resources';
  // Where the emulator reads its resources when the link's come first:
  // links to the files of both folders, in memory only.
  const MERGED = '/sb-resources';

  function hasFiles(FS, path) {
    return FS.analyzePath(path).exists && collect(FS, path, '', []).length > 0;
  }

  function empty(FS, path) {
    for (const name of FS.readdir(path)) {
      if (name === '.' || name === '..') continue;
      const full = path + '/' + name;
      if (FS.isDir(FS.stat(full).mode)) {
        empty(FS, full);
        FS.rmdir(full);
      } else {
        FS.unlink(full);
      }
    }
  }

  // Keeps the resources of a .zip as the link's, in place of those of a
  // link before: the files of its `resources` folder, or, in a .zip
  // without one, all of its files. The user's own resources are never
  // written. Returns how many files were kept.
  async function keepLinked(module, buffer, limit) {
    const { FS } = module;
    const named = [];
    for (const { name, data } of await unzip(buffer, limit)) {
      const parts = plainParts(name);
      if (!parts) continue;
      if (parts[0] === 'smilebasic-emulator') parts.shift();
      named.push({ parts, data });
    }
    const inFolder = named.filter(file => file.parts[0] === 'resources' && file.parts.length > 1);
    const files = inFolder.length ? inFolder.map(file => ({ ...file, parts: file.parts.slice(1) })) : named;
    if (files.length === 0) throw new Error('The .zip file has no resources.');
    if (FS.analyzePath(LINKED).exists) empty(FS, LINKED);
    for (const { parts, data } of files) {
      FS.mkdirTree([LINKED, ...parts.slice(0, -1)].join('/'));
      FS.writeFile([LINKED, ...parts].join('/'), data);
    }
    await store(FS);
    return files.length;
  }

  // Makes the folder the emulator reads when the link's resources come
  // first, and returns its path: each of the link's files, and each of the
  // user's own that the link has none of.
  function mergeLinked(FS) {
    FS.mkdirTree(MERGED);
    const taken = new Set();
    for (const folder of [LINKED, RESOURCES]) {
      if (!FS.analyzePath(folder).exists) continue;
      for (const name of FS.readdir(folder)) {
        if (name === '.' || name === '..' || taken.has(name)) continue;
        taken.add(name);
        FS.symlink(folder + '/' + name, MERGED + '/' + name);
      }
    }
    return MERGED;
  }

  function download(blob, name) {
    const link = document.createElement('a');
    link.href = URL.createObjectURL(blob);
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60000);
  }

  // Wires the Files panel: `toggle` shows and hides `root`, which holds the
  // buttons of index.html.
  function panel(module, toggle, root) {
    const find = id => root.querySelector('#' + id);
    const status = find('files-status');
    const input = find('files-input');
    toggle.onclick = () => root.classList.toggle('open');
    find('files-backup').onclick = () => {
      try {
        download(backup(module), 'smilebasic-emulator.zip');
        status.textContent = 'Saved.';
      } catch (error) {
        status.textContent = error.message;
      }
    };
    const load = async file => {
      status.textContent = 'Loading ' + file.name + '...';
      try {
        const { written, skipped } = await restore(module, await file.arrayBuffer());
        status.textContent = `Loaded ${written} files` + (skipped ? `, left out ${skipped}.` : '.') + ' Restarting...';
        location.reload();
      } catch (error) {
        status.textContent = error.message;
      }
    };
    find('files-restore').onclick = () => input.click();
    input.onchange = () => {
      if (input.files[0]) load(input.files[0]);
      input.value = '';
    };
    addEventListener('dragover', event => event.preventDefault());
    addEventListener('drop', event => {
      event.preventDefault();
      const file = event.dataTransfer.files[0];
      if (file) {
        root.classList.add('open');
        load(file);
      }
    });
  }

  return {
    mount, panel, backup, restore, hasFiles, keepLinked, mergeLinked,
    zip, unzip, collect, download, plainParts, safeParts, DATA, RESOURCES, LINKED,
  };
})();
