const DEFAULT_PORT = 47392;

const api = typeof browser !== "undefined" ? browser : chrome;

async function getConfig() {
  const data = await api.storage.local.get({
    port: DEFAULT_PORT,
    interceptDownloads: true,
    minSizeBytes: 0,
  });
  return data;
}

function baseUrl(port) {
  return `http://127.0.0.1:${port}`;
}

async function isBridgeAlive(port) {
  try {
    const res = await fetch(`${baseUrl(port)}/health`, {
      signal: AbortSignal.timeout(1200),
    });
    return res.ok;
  } catch {
    return false;
  }
}

async function updateBadge() {
  const { port } = await getConfig();
  const ok = await isBridgeAlive(port);
  await api.action.setBadgeText({ text: ok ? "ON" : "OFF" });
  await api.action.setBadgeBackgroundColor({
    color: ok ? "#22c55e" : "#64748b",
  });
}

async function sendHttpDownload({ url, filename, referer }) {
  const { port } = await getConfig();
  const res = await fetch(`${baseUrl(port)}/api/download`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      url,
      filename: filename || null,
      referer: referer || null,
      user_agent: navigator.userAgent,
    }),
  });
  if (!res.ok) {
    throw new Error(`AlitaDM returned ${res.status}`);
  }
  return res.json();
}

async function sendVideoDownload({ url }) {
  const { port } = await getConfig();
  const res = await fetch(`${baseUrl(port)}/api/video`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ url }),
  });
  if (!res.ok) {
    throw new Error(`AlitaDM returned ${res.status}`);
  }
  return res.json();
}

function setupMenus() {
  api.contextMenus.removeAll(() => {
    api.contextMenus.create({
      id: "alitadm-download-link",
      title: "Download with AlitaDM",
      contexts: ["link", "image", "video", "audio"],
    });
    api.contextMenus.create({
      id: "alitadm-download-video",
      title: "Download Video with AlitaDM (yt-dlp)",
      contexts: ["page", "link", "video"],
    });
  });
}

api.runtime.onInstalled.addListener(() => {
  setupMenus();
  updateBadge();
});

api.runtime.onStartup.addListener(() => {
  updateBadge();
});

api.contextMenus.onClicked.addListener(async (info, tab) => {
  const targetUrl = info.linkUrl || info.srcUrl || info.pageUrl;
  if (!targetUrl) return;

  try {
    if (info.menuItemId === "alitadm-download-video") {
      await sendVideoDownload({ url: targetUrl });
    } else {
      await sendHttpDownload({
        url: targetUrl,
        referer: tab?.url,
      });
    }
    api.notifications.create({
      type: "basic",
      iconUrl: "icons/icon48.png",
      title: "AlitaDM",
      message: `Queued: ${targetUrl}`,
    });
  } catch (err) {
    api.notifications.create({
      type: "basic",
      iconUrl: "icons/icon48.png",
      title: "AlitaDM Offline",
      message: "Start `alitadm gui` or `alitadm serve` to receive downloads.",
    });
  }
});

api.downloads.onCreated.addListener(async (item) => {
  const cfg = await getConfig();
  if (!cfg.interceptDownloads) return;

  const url = item.finalUrl || item.url;
  if (!url || !/^https?:\/\//i.test(url)) return;
  if (cfg.minSizeBytes > 0 && item.fileSize > 0 && item.fileSize < cfg.minSizeBytes) {
    return;
  }

  const alive = await isBridgeAlive(cfg.port);
  if (!alive) return; // Fall back to browser download when AlitaDM is offline.

  try {
    await api.downloads.cancel(item.id);
    await api.downloads.erase({ id: item.id });
    const filename = item.filename ? item.filename.split(/[/\\]/).pop() : null;
    await sendHttpDownload({
      url,
      filename,
      referer: item.referrer,
    });
  } catch {
    // Ignore errors so browser fallback or user retry remains unobstructed.
  }
});

api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg?.type === "refreshBadge") {
    updateBadge().then(() => sendResponse({ ok: true }));
    return true;
  }
  return false;
});
