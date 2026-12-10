import { Terminal } from "./vendor/xterm/xterm.mjs";
import { FitAddon } from "./vendor/xterm/addon-fit.mjs";
import { checkSupport, createKernel } from "./vendor/unkernel/web.mjs";

const statusPill = document.getElementById("status-pill");
const statusText = document.getElementById("status-text");
const runtimeMeta = document.getElementById("runtime-meta");
const errorBanner = document.getElementById("error-banner");
const btnRun = document.getElementById("btn-run");
const btnShell = document.getElementById("btn-shell");
const btnReset = document.getElementById("btn-reset");
const repoLink = document.getElementById("repo-link");
const termContainer = document.getElementById("terminal");

const term = new Terminal({
  cursorBlink: true,
  fontSize: 14,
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

const state = {
  config: null,
  vm: null,
  pty: null,
  ptyReader: null,
  bootId: 0,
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

function setStatus(kind, text) {
  state.status = kind;
  statusPill.className = `status-pill status-${kind}`;
  statusText.textContent = text;
}

function showError(msg) {
  errorBanner.textContent = msg;
  errorBanner.classList.remove("hidden");
  setStatus("error", "Error");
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
  await closeActivePty();

  const cols = Math.max(term.cols || 80, 20);
  const rows = Math.max(term.rows || 24, 8);
  const env = {
    PATH: "/demo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    HOME: "/demo/work",
    TERM: "xterm-256color",
    COLORTERM: "truecolor",
    LANG: "C.UTF-8",
    PS1: "\\[\\033[1;34m\\]\\w\\[\\033[0m\\] $ ",
  };

  let file = "/bin/sh";
  let args = [];
  if (mode === "demo") {
    args = ["-c", buildLauncherScript(state.config.command, state.config.afterExit)];
  } else {
    args = ["-c", 'printf "\\033[90m[cli2web] Interactive Linux shell in /demo/work. Installed tools: /demo/bin\\033[0m\\r\\n"; exec /bin/sh'];
  }

  const pty = await state.vm.spawn(file, args, {
    cols,
    rows,
    cwd: "/demo/work",
    user: "root",
    env,
  });
  state.pty = pty;

  const reader = pty.output.getReader();
  state.ptyReader = reader;
  const currentBootId = state.bootId;

  (async () => {
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (currentBootId !== state.bootId) break;
        if (value && value.length) {
          term.write(value);
        }
      }
    } catch {
      // Closed on reset or switch
    }
  })();

  term.focus();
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
  clearError();
  setButtonsEnabled(false);
  await stopVm();

  term.reset();
  term.writeln("\x1b[90m[cli2web] Booting Linux 7.x on WebAssembly (unkernel)…\x1b[0m");
  setStatus("booting", "Checking browser…");

  const support = await checkSupport();
  if (!support.ok) {
    const details = (support.problems || []).join("\n");
    showError(
      `This browser does not support WebAssembly JSPI required by unkernel.\n\n` +
        `Supported browsers: Chrome / Edge 137+, Firefox 153+, Safari 27+.\n\n` +
        `Details:\n${details}`
    );
    term.writeln("\x1b[31m[cli2web] Browser check failed: WebAssembly JSPI is required.\x1b[0m");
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
    memoryMiB: cfg.memoryMiB || 256,
    consoleSize: { cols: Math.max(term.cols || 80, 20), rows: Math.max(term.rows || 24, 8) },
    onProgress: (p) => {
      if (myBootId !== state.bootId) return;
      if (p.stage === "download" && p.total) {
        const pct = Math.min(100, Math.round((p.loaded / p.total) * 100));
        setStatus("booting", `Loading kernel ${pct}%…`);
      } else if (p.stage === "compile") {
        setStatus("booting", "Compiling WebAssembly…");
      } else if (p.stage === "boot") {
        setStatus("booting", "Booting Linux…");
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
    setStatus("booting", "Loading demo payload…");
    const tarBytes = await loadTarPayload(diskUrl);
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

  setStatus("booting", "Mounting demo overlay…");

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
        "chmod +x /demo/bin/* 2>/dev/null || true",
        "mkdir -p /demo/work",
      ].join(" && ");

  const mountRes = await vm.exec("/bin/sh", ["-c", mountCmd], { user: "root" });
  if (mountRes.exitCode !== 0) {
    throw new Error(
      `Failed to mount demo filesystem (exit ${mountRes.exitCode}):\n${mountRes.stderr || mountRes.stdout}`
    );
  }

  const tMount = performance.now();
  state.metrics.mountReadyMs = Math.round(tMount - tStart);

  term.clear();
  await spawnTerminalSession("demo");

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

  runtimeMeta.textContent = `${state.mode} · ${cfg.disk.format.toUpperCase()} overlay · ${state.metrics.totalBootMs} ms`;
  setStatus("running", `Ready (${state.metrics.totalBootMs} ms)`);
  setButtonsEnabled(true);
}

btnRun.addEventListener("click", async () => {
  if (!state.vm) return;
  term.clear();
  await spawnTerminalSession("demo");
});

btnShell.addEventListener("click", async () => {
  if (!state.vm) return;
  term.clear();
  await spawnTerminalSession("shell");
});

btnReset.addEventListener("click", async () => {
  try {
    await bootVm();
  } catch (err) {
    showError(String(err?.message || err));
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
  runDemo: () => spawnTerminalSession("demo"),
  openShell: () => spawnTerminalSession("shell"),
  reset: () => bootVm(),
};

async function init() {
  try {
    const resp = await fetch("./config.json");
    if (!resp.ok) throw new Error(`Failed to load config.json: HTTP ${resp.status}`);
    const cfg = await resp.json();
    state.config = cfg;

    document.title = `${cfg.title} — Browser Demo`;
    document.getElementById("demo-title").textContent = cfg.title;
    document.getElementById("demo-desc").textContent = cfg.description || "";
    if (cfg.repoUrl) {
      repoLink.href = cfg.repoUrl;
      repoLink.classList.remove("hidden");
    }

    await bootVm();
  } catch (err) {
    console.error("[cli2web] boot failed:", err);
    showError(String(err?.message || err));
  }
}

init();
