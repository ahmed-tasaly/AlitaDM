const DEFAULT_PORT = 47392;
const api = typeof browser !== "undefined" ? browser : chrome;

const statusPill = document.getElementById("status-pill");
const urlInput = document.getElementById("url-input");
const interceptToggle = document.getElementById("intercept-toggle");
const portInput = document.getElementById("port-input");
const feedback = document.getElementById("feedback");
const downloadsList = document.getElementById("downloads-list");

function formatBytes(n) {
  if (!n) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

async function getPort() {
  const { port } = await api.storage.local.get({ port: DEFAULT_PORT });
  return port;
}

async function refresh() {
  const port = await getPort();
  try {
    const h = await fetch(`http://127.0.0.1:${port}/health`, {
      signal: AbortSignal.timeout(1200),
    });
    if (!h.ok) throw new Error();
    statusPill.textContent = "Connected";
    statusPill.className = "pill online";

    const r = await fetch(`http://127.0.0.1:${port}/api/downloads`);
    const items = await r.json();
    downloadsList.innerHTML = "";
    if (!items.length) {
      downloadsList.innerHTML = `<li class="dl-meta">No downloads in queue.</li>`;
      return;
    }
    for (const item of items.slice().reverse().slice(0, 8)) {
      const li = document.createElement("li");
      const pct = item.total ? ` (${((item.downloaded / item.total) * 100).toFixed(0)}%)` : "";
      li.innerHTML = `
        <div class="dl-title">${item.filename}</div>
        <div class="dl-meta">${item.status}${pct} • ${formatBytes(item.downloaded)}${
          item.total ? " / " + formatBytes(item.total) : ""
        }</div>
      `;
      downloadsList.appendChild(li);
    }
  } catch {
    statusPill.textContent = "Offline";
    statusPill.className = "pill offline";
    downloadsList.innerHTML = `<li class="dl-meta">Start <code>alitadm gui</code> or <code>alitadm serve</code>.</li>`;
  }
}

async function init() {
  const cfg = await api.storage.local.get({
    port: DEFAULT_PORT,
    interceptDownloads: true,
  });
  interceptToggle.checked = cfg.interceptDownloads;
  portInput.value = cfg.port;

  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  if (tab?.url && /^https?:\/\//i.test(tab.url)) {
    urlInput.value = tab.url;
  }
  await refresh();
}

document.getElementById("btn-http").addEventListener("click", async () => {
  const url = urlInput.value.trim();
  if (!url) return;
  const port = await getPort();
  try {
    const res = await fetch(`http://127.0.0.1:${port}/api/download`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ url }),
    });
    feedback.textContent = res.ok ? "Queued in AlitaDM." : `Error: ${res.status}`;
    await refresh();
  } catch {
    feedback.textContent = "AlitaDM is offline.";
  }
});

document.getElementById("btn-video").addEventListener("click", async () => {
  const url = urlInput.value.trim();
  if (!url) return;
  const port = await getPort();
  try {
    const res = await fetch(`http://127.0.0.1:${port}/api/video`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ url }),
    });
    feedback.textContent = res.ok ? "Video queued (yt-dlp)." : `Error: ${res.status}`;
    await refresh();
  } catch {
    feedback.textContent = "AlitaDM is offline.";
  }
});

interceptToggle.addEventListener("change", async () => {
  await api.storage.local.set({ interceptDownloads: interceptToggle.checked });
});

portInput.addEventListener("change", async () => {
  const port = Number(portInput.value) || DEFAULT_PORT;
  await api.storage.local.set({ port });
  api.runtime.sendMessage({ type: "refreshBadge" });
  await refresh();
});

document.getElementById("btn-refresh").addEventListener("click", refresh);

init();
