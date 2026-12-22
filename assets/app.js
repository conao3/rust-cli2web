import { Terminal } from "./vendor/xterm/xterm.mjs";
import { FitAddon } from "./vendor/xterm/addon-fit.mjs";
import { checkSupport, createKernel } from "./vendor/unkernel/web.mjs";

const demoTitle = document.getElementById("demo-title");
const statusPill = document.getElementById("status-pill");
const statusText = document.getElementById("status-text");
const errorBanner = document.getElementById("error-banner");
const bootOverlay = document.getElementById("boot-overlay");
const bootOverlayText = document.getElementById("boot-overlay-text");
const btnRun = document.getElementById("btn-run");
const btnShell = document.getElementById("btn-shell");
const btnReset = document.getElementById("btn-reset");
const repoLink = document.getElementById("repo-link");
const termContainer = document.getElementById("terminal");

const narrowQuery = window.matchMedia("(max-width: 720px)");

const term = new Terminal({
  cursorBlink: true,
  fontSize: narrowQuery.matches ? 11 : 14,
  lineHeight: 1.25,
  fontFamily:
    '"JetBrains Mono", "Fira Code", "SFMono-Regular", Menlo, Monaco, Consolas, "Liberation Mono", monospace',
  scrollback: 5000,
  theme: {
    background: "#0b0f14",
    foreground: "#e6edf3",
    cursor: "#58a6ff",
    cursorAccent: "#0b0f14",
    selectionBackground: "rgba(88, 166, 255, 0.3)",
    black: "#484f58",
    red: "#ff7b72",
    green: "#3fb950",
    yellow: "#d29922",
    blue: "#58a6ff",
    magenta: "#bc8cff",
    cyan: "#39c5cf",
    white: "#b1bac4",
    brightBlack: "#6e7681",
    brightRed: "#ffa198",
    brightGreen: "#56d364",
    brightYellow: "#e3b341",
    brightBlue: "#79c0ff",
    brightMagenta: "#d2a8ff",
    brightCyan: "#56d4dd",
    brightWhite: "#f0f6fc",
  },
});

const fitAddon = new FitAddon();
term.loadAddon(fitAddon);
term.open(termContainer);
fitAddon.fit();

// Allow keyboard users to escape xterm focus trap with Ctrl+Shift+Escape.
term.attachCustomKeyEventHandler((ev) => {
  if (ev.type === "keydown" && ev.ctrlKey && ev.shiftKey && ev.key === "Escape") {
    (btnRun.disabled ? demoTitle : btnRun).focus();
    return false;
  }
  return true;
});

const state = {
  config: null,
  vm: null,
  pty: null,
  ptyReader: null,
  bootId: 0,
  sessionId: 0,
  spawnId: 0,
  spawningBootId: 0,
  spawning: false,
  status: "init",
  mode: "unknown",
  transport: "unknown",
  metrics: {
    pageStartMs: performance.now(),
    bootStartMs: 0,
    kernelReadyMs: 0,
    mountReadyMs: 0,
    ptyReadyMs: 0,
    totalBootMs: 0,
  },
  tarBytesCache: null,
};

function setStatus(kind, text, announce = false) {
  state.status = kind;
  statusPill.className = `status-pill status-${kind}`;
  statusPill.setAttribute("aria-live", announce ? "polite" : "off");
  statusText.textContent = text;
}

function setOverlay(visible, text) {
  if (text !== undefined) {
    bootOverlayText.textContent = text;
  }
  bootOverlay.classList.toggle("hidden", !visible);
}

function showError(msg) {
  setOverlay(false);
  errorBanner.textContent = msg;
  errorBanner.classList.remove("hidden");
  setStatus("error", "Error", true);
  // Keep Reset VM enabled so visitors can recover without reloading the page.
  btnRun.disabled = true;
  btnShell.disabled = true;
  btnReset.disabled = false;
}

function clearError() {
  errorBanner.textContent = "";
  errorBanner.classList.add("hidden");
}

function setButtonsEnabled(enabled) {
  btnRun.disabled = !enabled;
  btnShell.disabled = !enabled;
  btnReset.disabled = !enabled;
}

function getBufferText() {
  const buf = term.buffer.active;
  const lines = [];
  for (let i = 0; i < buf.length; i++) {
    const line = buf.getLine(i);
    if (line) lines.push(line.translateToString(true));
  }
  while (lines.length && lines[lines.length - 1] === "") lines.pop();
  return lines.join("\n");
}

function sendInput(data) {
  if (!state.pty) return;
  try {
    Promise.resolve(state.pty.write(data)).catch(() => {});
  } catch {}
}

term.onData((data) => {
  sendInput(data);
});

let resizeTimer = null;
function handleResize() {
  const targetSize = narrowQuery.matches ? 11 : 14;
  if (term.options.fontSize !== targetSize) {
    term.options.fontSize = targetSize;
  }
  fitAddon.fit();
  if (state.pty && term.cols > 0 && term.rows > 0) {
    try {
      Promise.resolve(state.pty.resize(term.cols, term.rows)).catch(() => {});
    } catch {}
  }
}

const resizeObserver = new ResizeObserver(() => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(handleResize, 30);
});
resizeObserver.observe(termContainer);
window.addEventListener("resize", handleResize);

async function closeActivePty() {
  state.sessionId++;
  const reader = state.ptyReader;
  state.ptyReader = null;
  if (reader) {
    try {
      await reader.cancel();
    } catch {}
  }
  const pty = state.pty;
  state.pty = null;
  if (pty) {
    try {
      await pty.close();
    } catch {}
  }
}

async function stopVm() {
  await closeActivePty();
  const vm = state.vm;
  state.vm = null;
  if (vm) {
    try {
      await vm.stop();
    } catch {}
  }
}

function shellEscapeSingle(s) {
  return `'${s.replace(/'/g, "'\\''")}'`;
}

function buildLauncherScript(cmd, afterExit) {
  const escapedCmd = shellEscapeSingle(cmd);
  if (afterExit === "restart") {
    return `while true; do /bin/sh -c ${escapedCmd}; code=$?; printf "\\r\\n\\033[90m[cli2web] exited (%s). Restarting...\\033[0m\\r\\n" "$code"; sleep 1; done`;
  }
  return [
    `/bin/sh -c ${escapedCmd}`,
    `code=$?`,
    `printf "\\r\\n\\033[90m[cli2web] exited (code %s). Type %s to run again, or explore /demo/work.\\033[0m\\r\\n" "$code" ${escapedCmd}`,
    `exec /bin/sh`,
  ].join("; ");
}

async function spawnTerminalSession(mode) {
  if (!state.vm || !state.config) return;
  if (state.spawning && state.spawningBootId === state.bootId) return;

  const myBootId = state.bootId;
  const mySpawnId = ++state.spawnId;
  let spawned = false;
  state.spawning = true;
  state.spawningBootId = myBootId;
  setButtonsEnabled(false);

  try {
    await closeActivePty();
    if (myBootId !== state.bootId || mySpawnId !== state.spawnId) return;
    const mySessionId = state.sessionId;

    const cols = Math.max(term.cols || 80, 20);
    const rows = Math.max(term.rows || 24, 8);
    const env = {
      PATH: "/demo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
      HOME: "/demo/work",
      TERM: "xterm-256color",
      COLORTERM: "truecolor",
      LANG: "C.UTF-8",
      PS1: "\\[\\033[1;34m\\]\\w\\[\\033[0m\\] $ ",
      ...state.config.env,
    };

    const args =
      mode === "demo"
        ? ["-c", buildLauncherScript(state.config.command, state.config.afterExit)]
        : [
            "-c",
            'printf "\\033[90m[cli2web] Interactive Linux shell in /demo/work. Installed tools: /demo/bin\\033[0m\\r\\n"; exec /bin/sh',
          ];

    const pty = await state.vm.spawn("/bin/sh", args, {
      cols,
      rows,
      cwd: "/demo/work",
      user: "root",
      env,
    });
    if (
      myBootId !== state.bootId ||
      mySpawnId !== state.spawnId ||
      mySessionId !== state.sessionId
    ) {
      try {
        await pty.close();
      } catch {}
      return;
    }

    state.pty = pty;
    const reader = pty.output.getReader();
    state.ptyReader = reader;

    (async () => {
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (done) {
            if (myBootId === state.bootId && mySessionId === state.sessionId) {
              state.pty = null;
              state.ptyReader = null;
              term.write("\r\n\x1b[90m[session ended - click Restart demo or Shell]\x1b[0m\r\n");
              setStatus("exited", "Exited", true);
            }
            break;
          }
          if (myBootId !== state.bootId || mySessionId !== state.sessionId) break;
          if (value && value.length) {
            term.write(value);
          }
        }
      } catch {
        // Closed on reset or session switch
      }
    })();

    setStatus("running", "Ready", true);
    spawned = true;
    term.focus();
  } finally {
    if (myBootId === state.bootId && mySpawnId === state.spawnId) {
      state.spawning = false;
      state.spawningBootId = 0;
      if (spawned && state.vm && (state.status === "running" || state.status === "exited")) {
        setButtonsEnabled(true);
      }
    }
  }
}

async function startInteractiveSession(mode) {
  if (!state.vm || (state.spawning && state.spawningBootId === state.bootId)) return;
  try {
    clearError();
    term.clear();
    await spawnTerminalSession(mode);
  } catch (err) {
    showError(String(err?.message || err));
  }
}

async function loadTarPayload(url) {
  if (state.tarBytesCache) return state.tarBytesCache;
  const resp = await fetch(url);
  if (!resp.ok) {
    throw new Error(`Failed to fetch demo payload ${url}: HTTP ${resp.status}`);
  }
  const bytes = new Uint8Array(await resp.arrayBuffer());
  state.tarBytesCache = bytes;
  return bytes;
}

async function bootVm() {
  const myBootId = ++state.bootId;
  state.spawning = false;
  state.spawningBootId = 0;
  clearError();
  setButtonsEnabled(false);

  try {
    await stopVm();
    if (myBootId !== state.bootId) return;

    term.reset();
    setOverlay(true, "Checking browser support...");
    setStatus("booting", "Starting...");

    const support = await checkSupport();
    if (myBootId !== state.bootId) return;
    if (!support.ok) {
      const details = (support.problems || []).join("\n");
      showError(
        `This browser does not support WebAssembly JSPI required by unkernel.\n\n` +
          `Supported browsers: Chrome / Edge 137+, Firefox 153+, Safari 27+.\n\n` +
          `Details:\n${details}`
      );
      return;
    }

    const cfg = state.config;
    const tStart = performance.now();
    state.metrics.bootStartMs = tStart;

    const kernelUrl = new URL("./vendor/unkernel/unkernel.wasm", import.meta.url).href;
    const diskUrl = new URL(cfg.disk.url, import.meta.url).href;
    const isExt4 = cfg.disk.format === "ext4";

    const requestedWorker = cfg.workerMode !== "main";
    const wantCpus =
      requestedWorker && window.crossOriginIsolated && cfg.cpus > 1 ? cfg.cpus : 1;

    const baseOpts = {
      kernel: kernelUrl,
      memoryMiB: cfg.memoryMib || 256,
      consoleSize: { cols: Math.max(term.cols || 80, 20), rows: Math.max(term.rows || 24, 8) },
      onProgress: (p) => {
        if (myBootId !== state.bootId) return;
        if (p.stage === "download" && p.total) {
          const pct = Math.min(100, Math.round((p.loaded / p.total) * 100));
          setOverlay(true, `Loading Linux kernel (${pct}%)...`);
          setStatus("booting", `Loading ${pct}%`);
        } else if (p.stage === "compile") {
          setOverlay(true, "Compiling WebAssembly...");
          setStatus("booting", "Compiling...");
        } else if (p.stage === "boot") {
          setOverlay(true, "Booting Linux...");
          setStatus("booting", "Booting...");
        }
      },
      log: () => {},
    };

    if (isExt4) {
      baseOpts.disks = [
        {
          kind: "http",
          url: diskUrl,
          readOnly: true,
          ignoreValidator: true,
        },
      ];
    } else {
      setOverlay(true, "Loading demo files...");
      setStatus("booting", "Loading...");
      const tarBytes = await loadTarPayload(diskUrl);
      if (myBootId !== state.bootId) return;
      baseOpts.mounts = {
        "/mnt/host": {
          "demo.tar": tarBytes,
        },
      };
    }

    let vm;
    let actualWorker = requestedWorker;
    try {
      if (requestedWorker) {
        vm = await createKernel({ ...baseOpts, worker: true, cpus: wantCpus });
      } else {
        vm = await createKernel({ ...baseOpts, worker: false });
      }
    } catch (err) {
      if (myBootId !== state.bootId) return;
      if (cfg.workerMode === "auto" && requestedWorker) {
        console.warn("[cli2web] Worker boot failed, falling back to main thread:", err);
        actualWorker = false;
        vm = await createKernel({ ...baseOpts, worker: false });
      } else {
        throw err;
      }
    }

    if (myBootId !== state.bootId) {
      try {
        await vm.stop();
      } catch {}
      return;
    }

    state.vm = vm;
    const tKernel = performance.now();
    state.metrics.kernelReadyMs = Math.round(tKernel - tStart);

    setOverlay(true, "Preparing workspace...");
    setStatus("booting", "Mounting...");

    const mountCmd = isExt4
      ? [
          "mkdir -p /mnt/ro /mnt/ovl /demo",
          "mount -t ext4 -o ro /dev/wda /mnt/ro",
          "mount -t tmpfs tmpfs /mnt/ovl",
          "mkdir -p /mnt/ovl/upper /mnt/ovl/work",
          "mount -t overlay overlay -o lowerdir=/mnt/ro,upperdir=/mnt/ovl/upper,workdir=/mnt/ovl/work /demo",
          "mkdir -p /demo/work",
        ].join(" && ")
      : [
          "mkdir -p /demo",
          "mount -t tmpfs tmpfs /demo",
          "tar -xf /mnt/host/demo.tar -C /demo",
          "mkdir -p /demo/work",
        ].join(" && ");

    const mountRes = await vm.exec("/bin/sh", ["-c", mountCmd], { user: "root" });
    if (myBootId !== state.bootId) return;
    if (mountRes.exitCode !== 0) {
      throw new Error(
        `Failed to mount demo filesystem (exit ${mountRes.exitCode}):\n${mountRes.stderr || mountRes.stdout}`
      );
    }

    const tMount = performance.now();
    state.metrics.mountReadyMs = Math.round(tMount - tStart);

    term.clear();
    setOverlay(false);
    await spawnTerminalSession("demo");
    if (myBootId !== state.bootId) return;

    const tReady = performance.now();
    state.metrics.ptyReadyMs = Math.round(tReady - tStart);
    state.metrics.totalBootMs = state.metrics.ptyReadyMs;

    const stats = typeof vm.stats === "function" ? vm.stats() : null;
    const cpus = stats?.cpus || 1;
    const transport = vm.transport || (actualWorker ? "messages" : "inline");
    state.transport = transport;
    state.mode = actualWorker
      ? window.crossOriginIsolated
        ? `Worker + COI (${transport}, ${cpus} CPU)`
        : `Worker (${transport}, ${cpus} CPU)`
      : "Main thread (1 CPU)";
  } catch (err) {
    if (myBootId === state.bootId) {
      console.error("[cli2web] boot failed:", err);
      showError(String(err?.message || err));
    }
  }
}

btnRun.addEventListener("click", async () => {
  await startInteractiveSession("demo");
});

btnShell.addEventListener("click", async () => {
  await startInteractiveSession("shell");
});

btnReset.addEventListener("click", async () => {
  if (state.config) {
    await bootVm();
  } else {
    await init();
  }
});

window.__cli2web = {
  get status() {
    return state.status;
  },
  get mode() {
    return state.mode;
  },
  get transport() {
    return state.transport;
  },
  get crossOriginIsolated() {
    return !!window.crossOriginIsolated;
  },
  get metrics() {
    return { ...state.metrics };
  },
  get vm() {
    return state.vm;
  },
  get pty() {
    return state.pty;
  },
  getBufferText,
  sendInput,
  runDemo: () => startInteractiveSession("demo"),
  openShell: () => startInteractiveSession("shell"),
  reset: () => (state.config ? bootVm() : init()),
};

async function init() {
  try {
    const resp = await fetch("./config.json");
    if (!resp.ok) throw new Error(`Failed to load config.json: HTTP ${resp.status}`);
    const cfg = await resp.json();
    state.config = cfg;

    document.title = `${cfg.title} - Browser Demo`;
    demoTitle.textContent = cfg.title;
    document.getElementById("demo-desc").textContent = cfg.description || "";
    if (cfg.repoUrl) {
      try {
        const parsed = new URL(cfg.repoUrl, window.location.href);
        if (parsed.protocol === "https:" || parsed.protocol === "http:") {
          repoLink.href = parsed.href;
          repoLink.classList.remove("hidden");
        }
      } catch {}
    }

    if (cfg.coiEnabled && !window.crossOriginIsolated && window.__cli2webCoiPending) {
      setOverlay(true, "Enabling cross-origin isolation...");
      setStatus("booting", "Isolating...");
      await window.__cli2webCoiPending;
    }

    await bootVm();
  } catch (err) {
    console.error("[cli2web] init failed:", err);
    showError(String(err?.message || err));
  }
}

init();
