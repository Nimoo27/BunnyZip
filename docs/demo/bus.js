/* BunnyZip 官网交互演示 —— 父页面中央总线 + 模拟后端
 * 界面完全运行实机原页面（demo/app/index.html、progress.html）。
 * 这里模拟后端的职责只有四件事：窗口几何/显隐、跨窗口事件路由、
 * 用定时器推送真实格式的进度事件、按真实命令约定 resolve/reject。
 */
(function () {
  var STAGE_W = 1440, STAGE_H = 1008;
  var ARCHIVE_PATH = 'D:\\投放素材\\项目素材_2026.7z';
  var ARCHIVE_DEST = 'D:\\投放素材\\项目素材';

  var MB = 1048576, GB = 1024 * MB;

  // ---------- 演示压缩包条目（与实机初始原型数据同源：素材 / 脚本 + 视频 / 图片 / 表格 / 文本） ----------
  var T0 = new Date('2026-12-15T09:31:00').getTime();
  function tOff(days, hours) { return T0 + (days || 0) * 86400000 + (hours || 0) * 3600000; }
  var entriesSpec = [
    { name: '素材', dir: true, path: '素材', mtime: tOff(3, 4) },
    { name: '脚本', dir: true, path: '脚本', mtime: tOff(1, 50) },
    { name: '宣传片_4K.mp4', path: '宣传片_4K.mp4', size: 248.6 * MB, packed: 96.4 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x8A31F02C, mtime: tOff(0, 0), comment: '' },
    { name: '直播切片_01.mp4', path: '直播切片_01.mp4', size: 96.2 * MB, packed: 38.1 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x3F19B7D1, mtime: tOff(0, 0.05), comment: '' },
    { name: '直播切片_02.mp4', path: '直播切片_02.mp4', size: 91.8 * MB, packed: 36.5 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x77C10A22, mtime: tOff(0, 0.09), comment: '' },
    { name: '封面_主视觉.psd', path: '封面_主视觉.psd', size: 86.4 * MB, packed: 41.2 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x1B84E6F0, mtime: tOff(-1, 10.6), comment: '' },
    { name: '排期表.xlsx', path: '排期表.xlsx', size: 1.2 * MB, packed: 0.4 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x09B3C44D, mtime: tOff(-3, 1.5), comment: '' },
    { name: 'README.txt', path: 'README.txt', size: 3.1 * 1024, packed: 1.1 * 1024, method: 'LZMA2:384k AES-256', enc: true, crc: 0x61D0C8A9, mtime: tOff(-5, 6.8), comment: '解压后先看说明' },
    { name: '预览图_封面.png', path: '素材/预览图_封面.png', size: 18.4 * MB, packed: 16.1 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x55E2A91B, mtime: tOff(-1, 10.9), comment: '' },
    { name: '海报_备选.png', path: '素材/海报_备选.png', size: 12.2 * MB, packed: 10.8 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x22A1D403, mtime: tOff(-1, 9.2), comment: '' },
    { name: '投放脚本.md', path: '脚本/投放脚本.md', size: 64 * 1024, packed: 18 * 1024, method: 'LZMA2:384k AES-256', enc: true, crc: 0x2A77F105, mtime: tOff(-2, 5), comment: '' },
    { name: '排期表_备份.xlsx', path: '脚本/排期表_备份.xlsx', size: 0.9 * MB, packed: 0.3 * MB, method: 'LZMA2:384k AES-256', enc: true, crc: 0x71E2B881, mtime: tOff(-3, 0.5), comment: '' }
  ];

  function makeArchiveInfo(path) {
    var list = entriesSpec.map(function (e, i) {
      return {
        index: i, name: e.name, path: e.path, is_dir: !!e.dir,
        size: e.dir ? 0 : Math.round(e.size), packed: e.dir ? 0 : Math.round(e.packed),
        method: e.dir ? '' : e.method, encrypted: e.dir ? false : !!e.enc,
        mtime: e.mtime, crc: e.crc || 0, attrib: e.dir ? 16 : 32,
        comment: e.comment || '', host_os: 'NTFS'
      };
    });
    var files = list.filter(function (x) { return !x.is_dir; });
    var total = files.reduce(function (a, b) { return a + b.size; }, 0);
    var packed = files.reduce(function (a, b) { return a + b.packed; }, 0);
    return {
      name: '项目素材_2026.7z', path: path || ARCHIVE_PATH, format: '7z',
      encrypted: true, method: 'LZMA2:384k', total_size: total, packed_size: packed,
      created: tOff(-3, 4), comment: '2026 冬季投放素材归档 · 视频 / 封面 / 排期表',
      entries: list
    };
  }

  // 文件类型图标（SVG dataURL，Win11 文档折角风格）
  function svgUri(svg) { return 'data:image/svg+xml;utf8,' + encodeURIComponent(svg); }
  function docIcon(color, tag, inner) {
    return svgUri('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">' +
      '<path d="M6 3.5A2.5 2.5 0 0 1 8.5 1H20l6 6v20.5a2.5 2.5 0 0 1-2.5 2.5h-15A2.5 2.5 0 0 1 6 27.5v-24Z" fill="#f5f7fb" stroke="rgba(15,23,42,.18)" stroke-width="1"/>' +
      '<path d="M20 1v5a1 1 0 0 0 1 1h5l-6-6Z" fill="#cfd6e4"/>' + (inner || '') +
      '<rect x="3" y="18" width="22" height="11" rx="2.5" fill="' + color + '"/>' +
      '<text x="14" y="25.6" text-anchor="middle" font-family="Segoe UI,Arial,sans-serif" font-size="6.6" font-weight="700" fill="#fff">' + tag + '</text></svg>');
  }
  var folderIcon = svgUri('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">' +
    '<path d="M2.5 7.5A2.5 2.5 0 0 1 5 5h7.2c.8 0 1.5.3 2.1.9L16.5 8H27a2.5 2.5 0 0 1 2.5 2.5v14A2.5 2.5 0 0 1 27 27H5a2.5 2.5 0 0 1-2.5-2.5v-17Z" fill="#e8a930"/>' +
    '<path d="M2.5 11h27v14A2.5 2.5 0 0 1 27 27.5H5A2.5 2.5 0 0 1 2.5 25V11Z" fill="#ffd257"/></svg>');
  var imgInner = '<circle cx="11" cy="9" r="1.5" fill="#2bb673"/><path d="M7.5 14.8l4-4 3 2.8 2.5-2.3 4 3.8" fill="none" stroke="#2bb673" stroke-width="1.5" stroke-linecap="round"/>';
  var ICONS = {
    '__dir__': folderIcon, '': docIcon('#5b8def', 'FILE'),
    mp4: docIcon('#7c5cff', 'MP4', '<path d="M12 6.5l7.5 4.2-7.5 4.3V6.5Z" fill="#7c5cff"/>'),
    psd: docIcon('#31a8ff', 'PSD', '<path d="M8 6.5h4.5a2.5 2.5 0 0 1 0 5H8v-5Z" fill="none" stroke="#31a8ff" stroke-width="1.4"/>'),
    png: docIcon('#2bb673', 'PNG', imgInner), jpg: docIcon('#2bb673', 'JPG', imgInner), jpeg: docIcon('#2bb673', 'JPG', imgInner),
    xlsx: docIcon('#21a366', 'XLS', '<path d="M9 6l7 9M16 6l-7 9" stroke="#21a366" stroke-width="1.5" stroke-linecap="round"/>'),
    txt: docIcon('#5b8def', 'TXT', '<path d="M8.5 7h10M8.5 10h10M8.5 13h6" stroke="#5b8def" stroke-width="1.5" stroke-linecap="round"/>'),
    md: docIcon('#5b8def', 'MD')
  };

  // 缩略图 dataURL（运行时从缩略素材缩放生成，网格视图用）
  var thumbCache = {};
  function buildThumbs(cb) {
    var files = { png: 'assets/demo/banner_summer.png', psd: 'assets/demo/poster_launch.png', jpg: 'assets/demo/moodboard.png' };
    var keys = Object.keys(files), left = keys.length;
    keys.forEach(function (k) {
      var img = new Image();
      img.onload = function () {
        var c = document.createElement('canvas'); c.width = 128; c.height = 128;
        var g = c.getContext('2d');
        var s = Math.max(128 / img.width, 128 / img.height);
        g.drawImage(img, (128 - img.width * s) / 2, (128 - img.height * s) / 2, img.width * s, img.height * s);
        thumbCache[k] = c.toDataURL('image/jpeg', 0.85);
        if (--left === 0) cb();
      };
      img.onerror = function () { if (--left === 0) cb(); };
      img.src = files[k];
    });
  }

  // ---------- 窗口与 iframe 管理 ----------
  var wins = {};      // label -> { label, iframe, holder, kind, x, y, w, h, max, prev, visible, minimized, slotKey, loaded }
  var stageEl = null; // 窗口层容器 #winLayer
  var zCounter = 10;
  var hooks = { tabForWindow: {}, onWindowClosed: null, onWindowMinimized: null, onToast: null };

  function fmtBytes(b) {
    b = Number(b) || 0;
    if (b < 1024) return Math.round(b) + ' B';
    if (b < 1048576) return (b / 1024).toFixed(1) + ' KB';
    if (b < 1073741824) return (b / 1048576).toFixed(1) + ' MB';
    return (b / 1073741824).toFixed(2) + ' GB';
  }

  function syncFrameGeometry(w) {
    var vis = w.visible && !w.minimized;
    var el = w.iframe;
    el.style.left = '0px';
    el.style.top = '0px';
    el.style.width = w.w + 'px';
    el.style.height = w.h + 'px';
    el.style.display = vis ? 'block' : 'none';
    var cw = w.iframe.contentWindow;
    if (cw && cw.__bzSyncWall) {
      try { cw.__bzSyncWall(w.x, w.y, STAGE_W, STAGE_H); } catch (e) {}
    }
    if (w.holder) {
      w.holder.style.display = vis ? 'block' : 'none';
      w.holder.style.left = (w.inBox ? 0 : w.x) + 'px';
      w.holder.style.top = (w.inBox ? 0 : w.y) + 'px';
      w.holder.style.width = w.w + 'px';
      w.holder.style.height = w.h + 'px';
      w.holder.style.zIndex = w.z || zCounter;
    }
  }

  function ensureWin(label, opts) {
    opts = opts || {};
    if (wins[label]) {
      var ex = wins[label];
      if (opts.visible != null) ex.visible = opts.visible;
      if (opts.minimized != null) ex.minimized = opts.minimized;
      syncFrameGeometry(ex);
      return ex;
    }
    var w = {
      label: label, kind: opts.kind || 'main',
      x: opts.x != null ? opts.x : 160, y: opts.y != null ? opts.y : 136,
      w: opts.w || 1120, h: opts.h || 736, inBox: !!opts.inBox,
      max: false, prev: null, visible: opts.visible !== false, minimized: false,
      z: ++zCounter, loaded: false
    };
    var holder = document.createElement('div');
    holder.className = 'win-holder kind-' + w.kind + (w.kind === 'dlg' ? ' is-dlg' : '');
    var iframe = document.createElement('iframe');
    iframe.className = 'real-frame';
    iframe.setAttribute('allowtransparency', 'true');
    iframe.setAttribute('scrolling', 'no');
    iframe.src = opts.src;
    iframe.style.border = '0';
    iframe.style.background = 'transparent';
    iframe.style.position = 'absolute';
    iframe.style.display = 'block';
    holder.appendChild(iframe);
    (opts.parentEl || stageEl).appendChild(holder);
    w.holder = holder; w.iframe = iframe;
    wins[label] = w;
    iframe.addEventListener('load', function () {
      w.loaded = true;
      var cw = iframe.contentWindow;
      if (cw && cw.__bzSyncWall) { try { cw.__bzSyncWall(w.x, w.y, STAGE_W, STAGE_H); } catch (e) {} }
      if (opts.onLoad) opts.onLoad(w);
    });
    syncFrameGeometry(w);
    return w;
  }

  function removeWin(label) {
    var w = wins[label];
    if (!w) return;
    stopJob(label);
    if (w.holder && w.holder.parentNode) w.holder.parentNode.removeChild(w.holder);
    delete wins[label];
  }

  function emitToWin(label, evt, payload) {
    var w = wins[label];
    if (!w || !w.iframe || !w.iframe.contentWindow) return false;
    var fn = w.iframe.contentWindow.__bzEmit;
    if (typeof fn !== 'function') return false;
    try { fn(evt, payload); return true; } catch (e) { return false; }
  }

  function broadcast(evt, payload, exceptLabel) {
    Object.keys(wins).forEach(function (k) {
      if (k !== exceptLabel) emitToWin(k, evt, payload);
    });
  }

  // ---------- 模拟进度任务 ----------
  // job per progress window label：{ timer, kind, channel, total, done, out, rateMB, durSec, elapsed, paused, cancelled, resolve, reject, files, dest, archive, onFinishDirect, startedAt }
  var jobs = {};
  var jobToken = 0;

  var COMPRESS_FILES = ['宣传片_4K.mp4', '直播切片_01.mp4', '直播切片_02.mp4', '封面_主视觉.psd', '预览图_封面.png', '排期表.xlsx', '投放脚本.md', 'README.txt'];

  function stopJob(pLabel) {
    var j = jobs[pLabel];
    if (j) { clearInterval(j.timer); jobs[pLabel] = null; }
  }

  function pushProgress(j) {
    if (j.paused || j.cancelled) return;
    var evName = j.channel === 'compress' ? 'compress-progress' : 'extract-progress';
    var fileName = j.files[Math.min(j.files.length - 1, Math.floor((j.done / j.total) * j.files.length))];
    var payload = {
      done: Math.round(j.done), total: Math.round(j.total),
      pct: Math.min(100, (j.done / j.total) * 100),
      current: j.channel === 'compress' ? (j.srcDir + '\\' + fileName) : ('素材/' + fileName),
      cur_size: j.channel === 'compress' ? 96.4 * MB : 96.2 * MB
    };
    if (j.channel === 'compress') payload.out = Math.round(j.out);
    emitToWin(j.pLabel, evName, payload);
  }

  // 启动一个模拟后端任务：直接向小窗发 progress-init + 进度事件，结束后触发完成/取消结果
  function runDemoJob(opts) {
    var pLabel = opts.pLabel;
    stopJob(pLabel);
    var kind = opts.kind || 'compress';
    var channel = kind === 'compress' ? 'compress' : 'extract';
    var total = opts.total || (1.24 * GB);
    var dur = opts.duration || 11.0;
    var startPct = opts.startPct || 0;
    var st = {
      pLabel: pLabel, kind: kind, channel: channel, total: total,
      done: total * startPct / 100, out: total * 0.38 * (startPct / 100),
      dur: dur, elapsed: dur * startPct / 100, paused: false, cancelled: false,
      dest: opts.dest || (channel === 'compress' ? 'D:\\投放素材' : ARCHIVE_DEST),
      archive: opts.archive || ARCHIVE_PATH,
      srcDir: 'D:\\投放素材', files: COMPRESS_FILES.slice(),
      sub: opts.sub || '', directResult: opts.directResult !== false
    };
    jobs[pLabel] = st;
    var init = {
      kind: kind, sub: st.sub, canCancel: true, dest: st.dest, theme: opts.theme || currentTheme()
    };
    // 若窗口刚创建尚未就绪，等 load 后再发 init
    var w = wins[pLabel];
    var myToken = ++jobToken;
    var bootJob = function () {
      if (jobs[pLabel] !== st) return;
      st.startedAt = performance.now();
      emitToWin(pLabel, 'progress-init', init);
      // 给固实块/初始曲线一点采样时间
      // 先补几条历史文件进度事件：让「文件详情」像实机一样保留已完成文件记录
      for (var hf = 0; hf < 5; hf++) {
        var hp = startPct > 0 ? (startPct - 5) * (hf + 1) / 5 : (hf * 4.5);
        var hDone = st.total * Math.max(1, hp) / 100;
        var hName = COMPRESS_FILES[hf % COMPRESS_FILES.length];
        emitToWin(pLabel, st.channel === 'compress' ? 'compress-progress' : 'extract-progress', {
          done: Math.round(hDone), total: Math.round(st.total),
          pct: hp, current: (st.channel === 'compress' ? st.srcDir + '\\' : '素材/') + hName,
          cur_size: Math.round(40 * MB + hf * 17 * MB)
        });
      }
      st.timer = setInterval(function () {
        if (st.cancelled || st.paused) return;
        var dt = 0.28;
        st.elapsed += dt;
        var frac = st.elapsed / st.dur;
        // 前快后略缓的自然曲线
        var shaped = 1 - Math.pow(1 - Math.min(frac, 1), 1.18);
        st.done = Math.min(st.total, st.total * (startPct / 100 + (1 - startPct / 100) * shaped));
        st.out = st.done * 0.387;
        pushProgress(st);
        if (st.done >= st.total - 1) {
          clearInterval(st.timer);
          jobs[pLabel] = null;
          var secs = st.elapsed + (startPct > 0 ? 6.4 : 0);
          var destLabel = channel === 'compress' ? fmtBytes(st.total) + ' → ' + fmtBytes(st.out) + ' · 用时 ' + secs.toFixed(1) + ' 秒' : '已解压到 ' + st.dest;
          if (st.directResult) {
            emitToWin(pLabel, 'progress-result', {
              ok: true,
              title: channel === 'compress' ? '压缩完成' : '解压完成',
              sub: destLabel,
              elapsed: secs,
              totalBytes: st.total,
              outBytes: st.out,
              dest: st.dest
            });
          }
          if (st.onDone) st.onDone();
        }
      }, 280);
    };
    if (w && w.loaded && w.iframe.contentWindow.__bzEmit) bootJob();
    else if (w) w.iframe.addEventListener('load', function () { setTimeout(bootJob, 60); }, { once: true });
    return st;
  }

  // 主界面发起的真实任务（extract_all / compress_start / test_archive）：Promise 在模拟任务结束时 resolve/reject
  function runBackendTask(cmd, args, fromLabel) {
    var pLabel = args.taskId || (cmd === 'compress_start' ? 'prog-compress' : 'prog-extract');
    // 保证目标小窗存在并可见
    ensureProgressWindowForJob(pLabel, cmd === 'compress_start' ? 'compress' : (args.op || 'extract'), cmd === 'compress_start' ? 'D:\\投放素材' : ARCHIVE_DEST, true);
    var kind = cmd === 'compress_start' ? 'compress' : 'extract';
    var channel = kind === 'compress' ? 'compress' : 'extract';
    var total = kind === 'compress' ? 1.24 * GB : (makeArchiveInfo().total_size);
    var duration = kind === 'compress' ? 10.5 : 9.0;
    return new Promise(function (resolve, reject) {
      var prev = jobs[pLabel];
      if (prev && prev.backendResolve) {
        // 上一个未结束的任务被打断
        clearInterval(prev.timer);
      }
      var st = {
        pLabel: pLabel, kind: kind, channel: channel, total: total,
        done: 0, out: 0, dur: duration, elapsed: 0, paused: false, cancelled: false,
        dest: args.dest || (kind === 'compress' ? 'D:\\投放素材' : ARCHIVE_DEST),
        archive: ARCHIVE_PATH, srcDir: 'D:\\投放素材', files: COMPRESS_FILES.slice(),
        backendResolve: resolve, backendReject: reject, backendCmd: cmd
      };
      jobs[pLabel] = st;
      st.timer = setInterval(function () {
        if (st.cancelled || st.paused) return;
        st.elapsed += 0.28;
        var frac = st.elapsed / st.dur;
        var shaped = 1 - Math.pow(1 - Math.min(frac, 1), 1.15);
        st.done = Math.min(st.total, st.total * shaped);
        st.out = st.done * 0.377;
        pushProgress(st);
        if (st.done >= st.total - 1) {
          clearInterval(st.timer);
          jobs[pLabel] = null;
          if (cmd === 'compress_start') {
            var outPath = args.out || 'D:\\投放素材\\项目素材_压缩.7z';
            resolve({ out_path: outPath, in_size: Math.round(total), out_size: Math.round(st.out), elapsed_ms: Math.round(st.elapsed * 1000) });
          } else if (cmd === 'test_archive') {
            resolve({ items: 12, bytes: Math.round(total), elapsed_ms: Math.round(st.elapsed * 1000) });
          } else {
            resolve(true);
          }
        }
      }, 280);
    });
  }

  function cancelBackendJob(pLabel, byUserClose) {
    var j = jobs[pLabel];
    if (j) {
      clearInterval(j.timer);
      jobs[pLabel] = null;
      if (j.backendReject) {
        // 主界面 catch 到 cancel 后走 progwin.finish → progress-result，真实渲染「已取消」页
        j.backendReject('BZERR:' + JSON.stringify({ kind: 'cancel', op: j.backendCmd === 'test_archive' ? 'test' : 'extract', done: 0, total: Math.round(j.total), archive: j.archive, dest: j.dest }));
        return;
      }
      // 直接演示任务：给真实小窗发取消结果
      emitToWin(pLabel, 'progress-result', {
        ok: false, title: '已取消', sub: '操作已取消', detail: '',
        ui: { kind: 'cancel', op: j.kind === 'compress' ? 'compress' : 'extract', done: 0, total: Math.round(j.total), archive: j.archive, dest: j.dest }
      });
      return;
    }
    if (byUserClose) {
      emitToWin(pLabel, 'progress-result', {
        ok: false, title: '已取消', sub: '操作已取消', detail: '',
        ui: { kind: 'cancel', op: 'extract', done: 0, total: 1, archive: ARCHIVE_PATH, dest: ARCHIVE_DEST }
      });
    }
  }

  // 当前主题（深/浅）
  var curTheme = 'dark';
  function currentTheme() { return curTheme; }

  // ---------- 弹窗窗口管理（真实 index.html?dlg=win 弹窗） ----------
  var dlgStates = {}; // label -> { kind, payload, width, height }
  var dlgWraps = {};  // label -> holder div (绝对定位于 stageEl)
  var DIALOG_LABELS = { main: 'dlg' };

  function openDialogBox(args) {
    var label = (args.label && args.label !== 'main') ? args.label : 'dlg';
    if (label === 'dlg' && !args.label) label = 'dlg';
    // 同 label 单例：先移除旧的
    if (wins[label]) removeWin(label);
    dlgStates[label] = { kind: args.kind, payload: args.payload, width: args.width || 420, height: args.height || 320 };
    var holder = document.createElement('div');
    holder.className = 'dlg-window-box';
    // 弹窗位置：舞台居中略偏上
    var x = Math.round((STAGE_W - (args.width || 420)) / 2);
    var y = Math.round(Math.max(30, (STAGE_H - (args.height || 360)) / 2 - 30));
    holder.style.left = x + 'px'; holder.style.top = y + 'px';
    holder.style.width = (args.width || 420) + 'px';
    holder.style.height = (args.height || 320) + 'px';
    holder.style.zIndex = ++zCounter + 500;
    stageEl.appendChild(holder);

    var w = ensureWin(label, {
      kind: 'dlg', inBox: true, x: 0, y: 0, w: args.width || 420, h: args.height || 320,
      visible: true, parentEl: holder,
      src: 'demo/app/index.html?dlg=win&label=' + encodeURIComponent(label) 
    });
    // dlg 内窗口坐标是相对弹层 holder 的 (0,0)；几何跟随 dialog_resize 调整 holder
    w.holder.style.left = '0px'; w.holder.style.top = '0px';
    w.x = 0; w.y = 0;
    dlgWraps[label] = { holder: holder, x: x, y: y, w: args.width || 420, h: args.height || 320, kind: args.kind };
    w._dlgBox = dlgWraps[label];
    syncFrameGeometry(w);
    return true;
  }

  function closeDialogBox(label) {
    label = label || 'dlg';
    var box = dlgWraps[label];
    var kind = box ? box.kind : (dlgStates[label] && dlgStates[label].kind);
    if (wins[label]) {
      wins[label].kind = 'dlg-removed';
      removeWin(label);
    } else if (box && box.holder && box.holder.parentNode) {
      box.holder.parentNode.removeChild(box.holder);
    }
    delete dlgWraps[label];
    delete dlgStates[label];
    if (kind) emitToWin('main', 'dialog-closed', { kind: kind });
  }

  function closeAllDialogs() {
    Object.keys(dlgWraps).forEach(closeDialogBox);
  }

  // 进度窗口：与标签绑定的 4 个小窗实例
  var PROG_LABEL_TO_SLOT = {
    'prog-compress': 'compress',
    'prog-compress-done': 'compressDone',
    'prog-extract': 'extract',
    'prog-extract-done': 'extractDone'
  };
  var SLOT_TO_PROG_LABEL = {};
  Object.keys(PROG_LABEL_TO_SLOT).forEach(function (k) { SLOT_TO_PROG_LABEL[PROG_LABEL_TO_SLOT[k]] = k; });

  function progressSlotLabel(initKind) {
    return (initKind === 'compress' || initKind === 'update' || initKind === 'encrypt') ? 'prog-compress' : 'prog-extract';
  }

  function centerProgressWin(w) {
    var nw = w.w || 392;
    w.w = 392;
    w.x = Math.round((STAGE_W - w.w) / 2);
    w.y = optsDefaultProgY();
    w.minimized = false;
    w.visible = true;
  }
  function optsDefaultProgY() { return 316; }

  // 确保演示小窗存在并准备好接收任务
  function ensureProgressWindowForJob(pLabel, kind, dest, fromMain) {
    var w = wins[pLabel];
    if (!w) {
      w = ensureWin(pLabel, {
        kind: 'prog', x: 0, y: optsDefaultProgY(), w: 392, h: 330, visible: true,
        src: 'demo/app/progress.html?label=' + encodeURIComponent(pLabel)
      });
    }
    w.visible = true; w.minimized = false;
    w.z = ++zCounter;
    w.w = 392; w.x = Math.round((STAGE_W - w.w) / 2); w.y = optsDefaultProgY();
    syncFrameGeometry(w);
    if (fromMain) {
      var slot = PROG_LABEL_TO_SLOT[pLabel] || (kind === 'compress' ? 'compress' : 'extract');
      if (hooks.activateSlot) hooks.activateSlot(slot, true);
    }
    return w;
  }

  // ---------- 命令分发 ----------
  var launchGiven = false;
  var invokeHandlers = {
    take_launch_action: function () {
      if (launchGiven) return null;
      launchGiven = true;
      return { action: 'open', paths: [ARCHIVE_PATH] };
    },
    open_archive: function (args) { return makeArchiveInfo(args.path || ARCHIVE_PATH); },
    file_icons: function (args) {
      var out = {};
      (args.keys || []).forEach(function (k) { if (ICONS[k]) out[k] = ICONS[k]; });
      if (!out['']) out[''] = ICONS[''];
      return out;
    },
    image_thumbnails: function (args) {
      var info = makeArchiveInfo();
      var out = [];
      (args.indices || []).forEach(function (idx) {
        var e = info.entries[idx];
        if (!e) return;
        var ext = (e.name.split('.').pop() || '').toLowerCase();
        var key = ext === 'png' ? 'png' : (ext === 'psd' ? 'psd' : 'jpg');
        if (thumbCache[key]) out.push({ index: idx, data: thumbCache[key] });
      });
      return out;
    },
    recent_list: function () { return [{ path: ARCHIVE_PATH, name: '项目素材_2026.7z', time: tOff(0, 2), size: 468 * MB, format: '7z' }]; },
    recent_clear: function () { return null; },
    pw_list: function () { return [{ id: 1, title: '项目素材_2026.7z', password: 'demo-2026', added: tOff(0, 1) }]; },
    pw_save: function (args) { return [{ id: (args && args.id) || 1, title: (args && args.title) || '项目素材_2026.7z', password: (args && args.password) || 'demo-2026' }]; },
    check_update: function () { return { has_update: false }; },
    is_primary_instance: function () { return false; },
    devmode_enabled: function () { return false; },
    settings_mirror_load: function () { return null; },
    settings_mirror_save: function () { return null; },
    preflight_extract: function () { return { ok: true }; },
    extract_conflicts: function () { return []; },
    extract_password_required: function () { return false; },

    progress_open: function (args, fromLabel) {
      var init = args.init || {};
      var pLabel = progressSlotLabel(init.kind);
      ensureProgressWindowForJob(pLabel, init.kind, init.dest, true);
      // 新任务：通知进度窗口重新初始化（若已加载则直接发事件；未加载则等 load）
      var w = wins[pLabel];
      stopJob(pLabel);
      var deliver = function () {
        emitToWin(pLabel, 'progress-init', Object.assign({ theme: currentTheme() }, init));
      };
      if (w.loaded && w.iframe.contentWindow.__bzEmit) setTimeout(deliver, 20);
      else w.iframe.addEventListener('load', function () { setTimeout(deliver, 60); }, { once: true });
      // 记录主界面等待中的任务绑定
      w._pendingFromMain = true;
      return pLabel;
    },
    progress_finish: function (args, fromLabel) {
      var tid = args.taskId || fromLabel;
      var pLabel = (tid && wins[tid]) ? tid : (String(tid).indexOf('prog-') === 0 ? tid : fromLabel);
      emitToWin(pLabel, 'progress-result', args.result || { ok: true, title: '完成' });
      return null;
    },
    progress_state: function () { return null; },
    progress_close: function (args, fromLabel) {
      var w = wins[fromLabel];
      if (w) {
        // 小窗自己请求关闭：停掉仍在跑的任务，隐藏小窗并通知外层（外层切回主程序界面）
        stopJob(fromLabel);
        w.minimized = false; w.visible = false;
        syncFrameGeometry(w);
        if (hooks.onProgHidden) hooks.onProgHidden(fromLabel, 'closed');
      }
      return null;
    },
    progress_show_main: function () { return null; },
    progress_resume: function () { return null; },
    pause_compress: function (args, fromLabel) {
      // 暂停作用于当前正在跑的 job（按 fromLabel 对应的小窗优先，否则全部）
      var j = jobs[fromLabel];
      if (!j) {
        var keys = Object.keys(jobs);
        for (var i = 0; i < keys.length; i++) { if (!jobs[keys[i]].backendResolve || true) { j = jobs[keys[i]]; break; } }
      }
      if (j) j.paused = !!args.paused;
      return null;
    },
    cancel_extract: function (args, fromLabel) { cancelBackendJob(fromLabel); return null; },
    cancel_compress: function (args, fromLabel) { cancelBackendJob(fromLabel); return null; },
    extract_all: function (args, fromLabel) { return runBackendTask('extract_all', args, fromLabel); },
    extract_selected: function (args, fromLabel) { return runBackendTask('extract_selected', args, fromLabel); },
    test_archive: function (args, fromLabel) { return runBackendTask('test_archive', args, fromLabel); },
    compress_start: function (args, fromLabel) { return runBackendTask('compress_start', args, fromLabel); },
    cancel_update: function () { return null; },
    ui_action: function (args) {
      // 小窗按钮动作 → 主界面 ui-action 监听（真实 onUiAction）
      emitToWin('main', 'ui-action', { action: args.action, payload: args.payload || {} });
      return null;
    },
    reveal_path: function (args) {
      if (hooks.onToast) hooks.onToast('演示环境：这里会打开文件夹 ' + (args.path || '') + '（网页演示不访问本地磁盘）');
      return null;
    },
    show_main_window: function () {
      var m = wins.main; if (m) { m.visible = true; m.minimized = false; syncFrameGeometry(m); }
      return null;
    },
    error_open: function () {
      if (hooks.onToast) hooks.onToast('演示环境：预检全部通过，不触发错误弹窗');
      return null;
    },

    /* ---- 独立弹窗 ---- */
    dialog_open: function (args) { return openDialogBox(args); },
    dialog_state: function (args, fromLabel) {
      var st = dlgStates[fromLabel];
      return st ? { kind: st.kind, payload: st.payload } : null;
    },
    dialog_resize: function (args, fromLabel) {
      var lb = args.label || fromLabel || 'dlg';
      var box = dlgWraps[lb];
      if (box) {
        var nw = Math.round(args.width || box.w), nh = Math.round(args.height || box.h);
        box.x = Math.round((STAGE_W - nw) / 2);
        box.y = Math.round(Math.max(24, (STAGE_H - nh) / 2 - 26));
        box.w = nw; box.h = nh;
        box.holder.style.left = box.x + 'px';
        box.holder.style.top = box.y + 'px';
        box.holder.style.width = nw + 'px';
        box.holder.style.height = nh + 'px';
        var w = wins[lb];
        if (w) { w.w = nw; w.h = nh; syncFrameGeometry(w); }
      }
      return null;
    },
    dialog_close: function (args, fromLabel) { closeDialogBox(args && args.label || fromLabel || 'dlg'); return null; },
    dialog_focus: function () { return null; },
    dlg_post: function (args, fromLabel) { broadcast('dlg-post', args.msg, fromLabel); emitToWin('main', 'dlg-post', args.msg); return null; },
    dlg_send: function (args) { broadcast('main-post', args.msg); return null; },
    dlg_settings_emit: function (args) { emitToWin('main', 'dlg-settings-changed', { json: args.json }); return null; },
    dlg_post_to: function (args, fromLabel) { broadcast('dlg-post', args.msg, fromLabel); return null; },
    settings_save_all: function () { return null; },
    open_external: function () { return null; },
    shell_open: function () { return null; },
    menu_lab_open_window: function () { return null; }
  };

  var bus = {
    invoke: function (label, cmd, args) {
      if (invokeHandlers[cmd]) {
        try {
          var r = invokeHandlers[cmd](args || {}, label);
          return r instanceof Promise ? r : Promise.resolve(r);
        } catch (e) { return Promise.reject(String(e && e.message || e)); }
      }
      // 未列出的命令：不阻塞界面，返回 null
      return Promise.resolve(null);
    },
    emitFrom: function (fromLabel, evt, payload) { broadcast(evt, payload, fromLabel); },
    sendTo: function (target, evt, payload) {
      if (wins[target]) emitToWin(target, evt, payload);
      else broadcast(evt, payload);
    },
    winGeom: function (label) { var w = wins[label]; return w ? { x: w.x, y: w.y, w: w.w, h: w.h } : null; },
    stageW: function () { return STAGE_W; },
    stageH: function () { return STAGE_H; },
    winSetPos: function (label, x, y) {
      var w = wins[label];
      if (!w) return;
      w.x = x; w.y = y;
      if (w._dlgBox && label !== 'main') {
        // 弹窗内部 dlg 坐标以 holder 为参照，不移动外部弹层
        w.x = 0; w.y = 0;
      }
      syncFrameGeometry(w);
    },
    winSetSize: function (label, width, height) {
      var w = wins[label];
      if (!w) return;
      if (w.max && label === 'main') return; // 最大化时由外层控制
      w.w = Math.max(120, width); w.h = Math.max(80, height);
      syncFrameGeometry(w);
      emitToWin(label, '__resize');
    },
    winShow: function (label, on) {
      var w = wins[label];
      if (!w) return;
      w.visible = !!on; w.minimized = false;
      if (on) w.z = ++zCounter;
      syncFrameGeometry(w);
      if (!on && hooks.onProgHidden) hooks.onProgHidden(label, 'hidden');
    },
    winIsVisible: function (label) { var w = wins[label]; return !!(w && w.visible && !w.minimized); },
    winClose: function (label) {
      if (wins[label] && wins[label].kind === 'dlg') { closeDialogBox(label); return; }
      var w = wins[label];
      if (!w) return;
      if (label === 'main') {
        // 主窗点 X：先停掉它的任务？保留；隐藏主窗并通知外层显示占位卡
        w.visible = false; w.minimized = false;
        closeAllDialogs();
        syncFrameGeometry(w);
        if (hooks.onMainClosed) hooks.onMainClosed();
      } else {
        stopJob(label);
        w.visible = false;
        syncFrameGeometry(w);
        if (hooks.onProgHidden) hooks.onProgHidden(label, 'closed');
      }
    },
    winMinimize: function (label) {
      var w = wins[label];
      if (!w) return;
      w.minimized = true;
      syncFrameGeometry(w);
      if (label === 'main') { if (hooks.onMainMinimized) hooks.onMainMinimized(); }
      else if (hooks.onProgHidden) hooks.onProgHidden(label, 'min');
    },
    winMaximize: function (label, on) {
      var w = wins[label];
      if (!w || label !== 'main') return;
      if (on && !w.max) { w.prev = { x: w.x, y: w.y, w: w.w, h: w.h }; w.max = true; w.x = 0; w.y = 0; w.w = STAGE_W; w.h = STAGE_H; }
      else if (!on && w.max) { w.max = false; if (w.prev) { w.x = w.prev.x; w.y = w.prev.y; w.w = w.prev.w; w.h = w.prev.h; } }
      syncFrameGeometry(w);
      emitToWin(label, '__resize');
    },
    winToggleMax: function (label) { bus.winMaximize(label, !(wins[label] && wins[label].max)); },
    winIsMax: function (label) { return !!(wins[label] && wins[label].max); },
    bringToFront: function (label) { var w = wins[label]; if (w) { w.z = ++zCounter; if (w.holder) w.holder.style.zIndex = w.z; } },

    dialogOpenFile: function (label, opts) {
      // 返回模拟文件选择结果，让新建/添加/浏览流程在网页里能走通
      if (opts.directory) return Promise.resolve(opts.multiple ? ['D:\\素材导出'] : 'D:\\素材导出');
      if (opts.multiple) return Promise.resolve(['D:\\素材\\产品演示.mp4', 'D:\\素材\\封面海报.png', 'D:\\素材\\说明文档.txt']);
      return Promise.resolve('D:\\素材\\产品演示.mp4');
    },

    /* ---- 供外层 demo.html 调用的控制接口 ---- */
    init: function (layerEl, h) {
      stageEl = layerEl; hooks = Object.assign(hooks, h || {});
      buildThumbs(function () {});
    },
    setHooks: function (h) { hooks = Object.assign(hooks, h || {}); },
    createMain: function () {
      var w = ensureWin('main', { kind: 'main', x: 160, y: 136, w: 1120, h: 736, visible: true, src: 'demo/app/index.html?label=main' });
      return w;
    },
    restoreMain: function () {
      var w = wins.main || this.createMain();
      w.visible = true; w.minimized = false; w.z = ++zCounter;
      syncFrameGeometry(w);
    },
    ensureProg: function (slotKey) {
      var pLabel = SLOT_TO_PROG_LABEL[slotKey];
      if (!pLabel) return null;
      var w = wins[pLabel];
      if (!w) {
        w = ensureWin(pLabel, { kind: 'prog', x: 524, y: optsDefaultProgY(), w: 392, h: 330, visible: false, src: 'demo/app/progress.html?label=' + encodeURIComponent(pLabel) });
        w.visible = false;
      }
      return w;
    },
    showOnlyProg: function (slotKey) {
      Object.keys(SLOT_TO_PROG_LABEL).forEach(function (sk) {
        var lb = SLOT_TO_PROG_LABEL[sk];
        var w = wins[lb];
        if (!w) return;
        w.visible = (sk === slotKey);
        w.minimized = false;
        if (w.visible) w.z = ++zCounter;
        syncFrameGeometry(w);
      });
    },
    setMainVisible: function (on) {
      var m = wins.main;
      if (!m) return;
      m.visible = !!on; m.minimized = false;
      syncFrameGeometry(m);
    },
    // 演示标签：压缩 / 解压（从头播放或直接播一段进入完成态）
    playProg: function (slotKey, opts) {
      opts = opts || {};
      var w = this.ensureProg(slotKey);
      var pLabel = w.label;
      var kind = (slotKey === 'compress' || slotKey === 'compressDone') ? 'compress' : 'extract';
      w.w = 392; w.h = 330; w.x = Math.round((STAGE_W - w.w) / 2); w.y = optsDefaultProgY();
      w.visible = true; w.minimized = false; w.z = ++zCounter;
      syncFrameGeometry(w);
      var startPct = opts.doneView ? 68 : 0;
      var dur = opts.doneView ? 2.8 : 15.0;
      runDemoJob({
        pLabel: pLabel, kind: kind,
        sub: kind === 'compress' ? '4 个项目 → D:\\投放素材\\项目素材_2026.7z' : ('项目素材_2026.7z → ' + ARCHIVE_DEST),
        dest: kind === 'compress' ? 'D:\\投放素材' : ARCHIVE_DEST,
        total: kind === 'compress' ? (1.24 * GB) : (478.5 * MB),
        startPct: startPct, duration: dur, theme: curTheme,
        directResult: true
      });
    },
    replayCurrentProg: function (slotKey) { this.playProg(slotKey, { doneView: (slotKey === 'compressDone' || slotKey === 'extractDone') }); },
    // 小窗被关闭/最小化后重新打开（保留原状态或重开新任务）
    reopenProgWindow: function (pLabel) {
      var w = wins[pLabel];
      if (!w) return;
      w.visible = true; w.minimized = false; w.z = ++zCounter;
      syncFrameGeometry(w);
      emitToWin(pLabel, '__resize');
    },
    closeDialogs: closeAllDialogs,
    closeAllProgWindows: function () {
      Object.keys(SLOT_TO_PROG_LABEL).forEach(function (sk) { removeWin(SLOT_TO_PROG_LABEL[sk]); });
    },
    setTheme: function (theme) {
      curTheme = theme === 'light' ? 'light' : 'dark';
      broadcast('app-theme', curTheme);
      // 主界面若主题不一致，点击其真实 #themeToggle 切换
      var m = wins.main;
      if (m && m.loaded) {
        try {
          var doc = m.iframe.contentDocument;
          if (doc && doc.documentElement.dataset.theme !== curTheme) {
            var btn = doc.getElementById('themeToggle');
            if (btn) btn.click();
          }
        } catch (e) {}
      }
      Object.keys(dlgStates).forEach(function (lb) { emitToWin(lb, 'app-theme', curTheme); });
    },
    currentTheme: currentTheme,
    mainTheme: function () {
      var m = wins.main;
      if (m && m.loaded) { try { return m.iframe.contentDocument.documentElement.dataset.theme || 'dark'; } catch (e) {} }
      return curTheme;
    },
    resetAll: function () {
      Object.keys(jobs).forEach(stopJob);
      Object.keys(dlgWraps).forEach(function (k) {
        if (dlgWraps[k] && dlgWraps[k].holder && dlgWraps[k].holder.parentNode) dlgWraps[k].holder.parentNode.removeChild(dlgWraps[k].holder);
      });
      Object.keys(wins).forEach(removeWin);
      dlgStates = {}; dlgWraps = {};
      launchGiven = false;
      this.createMain();
    }
  };

  window.__BZ_BUS = bus;
})();
