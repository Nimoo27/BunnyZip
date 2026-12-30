/* BunnyZip 官网交互演示 —— 浏览器端 Tauri API 垫片
 * 只负责把 window.__TAURI__ 的调用转给父页面的模拟后端 window.parent.__BZ_BUS，
 * 界面 DOM、CSS、事件处理全部运行实机 archiver/dist 的原文件（见 demo/app/）。
 */
(function () {
  if (window.__TAURI__) return;
  var params = new URLSearchParams(location.search);
  var LABEL = params.get('label') || (params.get('dlg') ? 'dlg' : 'main');
  var bus = null;
  try { bus = window.parent && window.parent.__BZ_BUS; } catch (e) {}
  if (!bus) {
    try { window.parent.postMessage({ type: 'bz-demo-stub-blocked' }, '*'); } catch (e) {}
    return;
  }

  // 隔离 localStorage：避免演示读写 localStorage 污染官网或同页其它 iframe
  (function isolateStorage() {
    try {
      var mem = {};
      var st = {
        getItem: function (k) { return Object.prototype.hasOwnProperty.call(mem, k) ? mem[k] : null; },
        setItem: function (k, v) { mem[String(k)] = String(v); },
        removeItem: function (k) { delete mem[k]; },
        clear: function () { mem = {}; },
        key: function (i) { return Object.keys(mem)[i] || null; }
      };
      Object.defineProperty(st, 'length', { get: function () { return Object.keys(mem).length; } });
      Object.defineProperty(window, 'localStorage', { value: st, configurable: true });
    } catch (e) {}
  })();

  // 系统文件类型图标（内联 SVG dataURL，仿 Windows 11 图标造型）
  function svgUri(svg) { return 'data:image/svg+xml;utf8,' + encodeURIComponent(svg); }
  var ICONS = (function () {
    function doc(color, tag, inner) {
      return svgUri('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">' +
        '<path d="M6 3.5A2.5 2.5 0 0 1 8.5 1H20l6 6v20.5a2.5 2.5 0 0 1-2.5 2.5h-15A2.5 2.5 0 0 1 6 27.5v-24Z" fill="#f5f7fb" stroke="rgba(15,23,42,.16)" stroke-width="1"/>' +
        '<path d="M20 1v5a1 1 0 0 0 1 1h5l-6-6Z" fill="#cfd6e4"/>' +
        (inner || '') +
        '<rect x="3" y="18" width="22" height="11" rx="2.5" fill="' + color + '"/>' +
        '<text x="14" y="25.8" text-anchor="middle" font-family="Segoe UI,Arial,sans-serif" font-size="6.6" font-weight="700" fill="#fff" letter-spacing=".2">' + tag + '</text></svg>');
    }
    var folder = svgUri('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">' +
      '<path d="M2.5 7.5A2.5 2.5 0 0 1 5 5h7.2c.8 0 1.5.3 2.1.9L16.5 8H27a2.5 2.5 0 0 1 2.5 2.5v14A2.5 2.5 0 0 1 27 27H5a2.5 2.5 0 0 1-2.5-2.5v-17Z" fill="#e8a930"/>' +
      '<path d="M2.5 11h27v14A2.5 2.5 0 0 1 27 27.5H5A2.5 2.5 0 0 1 2.5 25V11Z" fill="#ffd257"/></svg>');
    var imgInner = '<circle cx="11" cy="9.5" r="1.6" fill="#2bb673"/><path d="M7.5 15l4-4 3 2.8 2.5-2.3 4 3.8" fill="none" stroke="#2bb673" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>';
    return {
      '__dir__': folder, '': doc('#5b8def', 'FILE'), dir: folder,
      mp4: doc('#7c5cff', 'MP4', '<path d="M12 7l7 4-7 4V7Z" fill="#7c5cff"/>'),
      mov: doc('#7c5cff', 'MOV'), mkv: doc('#7c5cff', 'MKV'),
      psd: doc('#31a8ff', 'PSD', '<path d="M8 7h4.5a2.5 2.5 0 0 1 0 5H8V7Z" fill="none" stroke="#31a8ff" stroke-width="1.5"/>'),
      png: doc('#2bb673', 'PNG', imgInner), jpg: doc('#2bb673', 'JPG', imgInner), jpeg: doc('#2bb673', 'JPG', imgInner), webp: doc('#2bb673', 'WEBP', imgInner),
      xlsx: doc('#21a366', 'XLS', '<path d="M9 6.5l7 9M16 6.5l-7 9" stroke="#21a366" stroke-width="1.6" stroke-linecap="round"/>'),
      xls: doc('#21a366', 'XLS'), csv: doc('#21a366', 'CSV'),
      txt: doc('#5b8def', 'TXT', '<path d="M8.5 7h10M8.5 10h10M8.5 13h6" stroke="#5b8def" stroke-width="1.5" stroke-linecap="round"/>'),
      md: doc('#5b8def', 'MD'), pdf: doc('#e2574c', 'PDF'), docx: doc('#2b6cd4', 'DOC'),
      '7z': svgUri('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect x="5" y="4" width="22" height="24" rx="3" fill="#6c7bff"/><rect x="10" y="4" width="12" height="3" fill="#4b58d6"/><path d="M16 11v9m0 0-3.5-3.5M16 20l3.5-3.5" stroke="#fff" stroke-width="2" fill="none" stroke-linecap="round" stroke-linejoin="round"/></svg>'),
      zip: svgUri('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect x="5" y="4" width="22" height="24" rx="3" fill="#4c9aff"/><rect x="13" y="4" width="6" height="2.5" fill="#fff"/><rect x="13" y="8.5" width="6" height="2.5" fill="#2b6cd4"/><rect x="13" y="13" width="6" height="2.5" fill="#fff"/><path d="M16 18v5" stroke="#fff" stroke-width="2" stroke-linecap="round"/></svg>')
    };
  })();

  // 监听器表
  var listeners = {}; // event -> Set<fn>
  var resizeCbs = new Set(), focusCbs = new Set();

  window.__bzEmit = function (evt, payload) {
    if (evt === '__resize') { resizeCbs.forEach(function (cb) { try { cb(); } catch (e) {} }); return; }
    if (evt === '__focus') { focusCbs.forEach(function (cb) { try { cb({ payload: payload }); } catch (e) {} }); return; }
    var set = listeners[evt];
    if (set) set.forEach(function (cb) { try { cb({ event: evt, payload: payload }); } catch (e) {} });
  };

  function notifyResize() { window.__bzEmit('__resize'); }

  // 壁纸层：让 CSS backdrop-filter 模糊到与舞台对齐的壁纸，模拟系统亚克力
  var WALL_URL = '../../assets/wall.jpg';
  window.__bzSyncWall = function (x, y, w, h) {
    var el = document.getElementById('__bzWall');
    if (!el) return;
    el.style.left = (-x) + 'px';
    el.style.top = (-y) + 'px';
    el.style.width = w + 'px';
    el.style.height = h + 'px';
  };
  var IS_DLG = !!params.get('dlg');
  function ensureWall() {
    if (IS_DLG || document.getElementById('__bzWall')) return;
    var st = document.createElement('style');
    st.textContent = '#__bzWall{position:fixed;z-index:0;pointer-events:none;background-repeat:no-repeat;background-size:100% 100%;}' +
      'html,body{background:transparent !important;}' +
      '.win-resize{display:none !important;}';
    (document.head || document.documentElement).appendChild(st);
    var d = document.createElement('div');
    d.id = '__bzWall';
    d.style.backgroundImage = 'url("' + WALL_URL + '")';
    var tint = document.createElement('div');
    tint.id = '__bzTint';
    tint.style.cssText = 'position:fixed;left:0;top:0;right:0;bottom:0;z-index:0;pointer-events:none;';
    d.style.filter = 'blur(10px) saturate(.82) brightness(.80)';
    d.style.transform = 'scale(1.03)';
    function syncTint() {
      var lt = document.documentElement.dataset.theme === 'light';
      tint.style.background = lt ? 'rgba(251,252,253,.52)' : 'rgba(24,22,21,.60)';
    }
    syncTint();
    try { new MutationObserver(syncTint).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] }); } catch (e) {}
    if (document.body) {
      document.body.insertBefore(d, document.body.firstChild);
      document.body.insertBefore(tint, d.nextSibling);
      var g = bus.winGeom(LABEL);
      if (g) window.__bzSyncWall(g.x, g.y, bus.stageW(), bus.stageH());
    } else {
      document.addEventListener('DOMContentLoaded', function () { ensureWall(); });
    }
  }
  ensureWall();

  // 虚拟窗口对象
  var PhysicalSize = function (width, height) { this.width = width; this.height = height; this.type = 'Physical'; };
  var PhysicalPosition = function (x, y) { this.x = x; this.y = y; this.type = 'Physical'; };
  function dpr() { return window.devicePixelRatio || 1; }

  var curWin = {
    get label() { return LABEL; },
    close: function () { bus.winClose(LABEL); return Promise.resolve(); },
    minimize: function () { bus.winMinimize(LABEL); return Promise.resolve(); },
    maximize: function () { bus.winMaximize(LABEL, true); return Promise.resolve(); },
    unmaximize: function () { bus.winMaximize(LABEL, false); return Promise.resolve(); },
    toggleMaximize: function () { bus.winToggleMax(LABEL); return Promise.resolve(); },
    isMaximized: function () { return Promise.resolve(bus.winIsMax(LABEL)); },
    outerPosition: function () { var g = bus.winGeom(LABEL) || { x: 0, y: 0 }; return Promise.resolve({ x: Math.round(g.x * dpr()), y: Math.round(g.y * dpr()) }); },
    innerPosition: function () { return this.outerPosition(); },
    setPosition: function (p) { bus.winSetPos(LABEL, p.x / dpr(), p.y / dpr()); return Promise.resolve(); },
    outerSize: function () { var g = bus.winGeom(LABEL) || { w: 392, h: 330 }; return Promise.resolve({ width: Math.round(g.w * dpr()), height: Math.round(g.h * dpr()) }); },
    innerSize: function () { return this.outerSize(); },
    setSize: function (s) { bus.winSetSize(LABEL, s.width / dpr(), s.height / dpr()); return Promise.resolve(); },
    show: function () { bus.winShow(LABEL, true); return Promise.resolve(); },
    hide: function () { bus.winShow(LABEL, false); return Promise.resolve(); },
    isVisible: function () { return Promise.resolve(bus.winIsVisible(LABEL)); },
    setFocus: function () { bus.bringToFront(LABEL); return Promise.resolve(); },
    unminimize: function () { bus.winShow(LABEL, true); return Promise.resolve(); },
    startDragging: function () { return Promise.resolve(); },
    startResizeDragging: function () { return Promise.resolve(); },
    onResized: function (cb) { resizeCbs.add(cb); return Promise.resolve(function () { resizeCbs.delete(cb); }); },
    onFocusChanged: function (cb) { focusCbs.add(cb); return Promise.resolve(function () { focusCbs.delete(cb); }); },
    listen: function (evt, cb) { return window.__TAURI__.event.listen(evt, cb); },
    emit: function (evt, payload) { return window.__TAURI__.event.emit(evt, payload); },
    scaleFactor: function () { return Promise.resolve(dpr()); },
    setDecorations: function () { return Promise.resolve(); },
    setAlwaysOnTop: function () { return Promise.resolve(); },
    setTitle: function () { return Promise.resolve(); },
    center: function () { return Promise.resolve(); }
  };

  window.__TAURI__ = {
    core: {
      invoke: function (cmd, args) {
        try { return Promise.resolve(bus.invoke(LABEL, cmd, args || {})); }
        catch (e) { return Promise.reject(String(e && e.message || e)); }
      },
      convertFileSrc: function (p) { return String(p || ''); }
    },
    event: {
      listen: function (evt, cb) {
        if (!listeners[evt]) listeners[evt] = new Set();
        listeners[evt].add(cb);
        return Promise.resolve(function () { listeners[evt].delete(cb); });
      },
      emit: function (evt, payload) { bus.emitFrom(LABEL, evt, payload); return Promise.resolve(); },
      emitTo: function (target, evt, payload) { bus.sendTo(target, evt, payload); return Promise.resolve(); }
    },
    window: {
      getCurrentWindow: function () { return curWin; },
      getCurrentWebviewWindow: function () { return curWin; },
      PhysicalSize: PhysicalSize,
      PhysicalPosition: PhysicalPosition,
      LogicalSize: PhysicalSize,
      LogicalPosition: PhysicalPosition
    },
    webviewWindow: {
      getCurrentWebviewWindow: function () { return curWin; }
    },
    webview: {
      getCurrentWebview: function () { return { setZoom: function () { return Promise.resolve(); } }; }
    },
    dialog: {
      open: function (opts) { return bus.dialogOpenFile(LABEL, opts || {}); },
      save: function (opts) { return Promise.resolve('D:\\新建压缩包.7z'); },
      message: function () { return Promise.resolve(); }
    }
  };
})();
