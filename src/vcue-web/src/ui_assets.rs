//! Embedded HTML/CSS/JS shell served at `GET /`, `GET /app.css`, and `GET /app.js`.
//!
//! 100% pure Rust (zero `.html`/`.css`/`.js` files on disk). Wave 2 `web-ui` replaces
//! these constants with the full Lico-grade VCUE Local Web Studio frontend.

pub const INDEX_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>VCUE Local Web Studio</title>
  <link rel="stylesheet" href="/app.css" />
</head>
<body class="theme-dark">
  <div id="app">
    <header class="topbar">
      <div class="brand">VCUE Local Web Studio</div>
      <div id="status-bar" class="status">Loading studio state...</div>
    </header>
    <main id="root" class="shell">
      <section class="card">
        <h1 id="heading">VCUE Studio Backend Ready</h1>
        <p id="summary">Connecting to <code>/api/state</code>...</p>
        <pre id="state-preview"></pre>
      </section>
    </main>
  </div>
  <script src="/app.js"></script>
</body>
</html>
"#;

pub const APP_CSS: &str = r#":root {
  --bg: #0f1217;
  --surface: #171c24;
  --border: #2c3545;
  --text: #eef2f7;
  --muted: #98a4b8;
  --accent: #3b82f6;
}
body.theme-light {
  --bg: #f6f8fb;
  --surface: #ffffff;
  --border: #d8dee9;
  --text: #111827;
  --muted: #4b5563;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  background: var(--bg);
  color: var(--text);
}
.topbar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding: 12px 20px;
  background: var(--surface);
  border-bottom: 1px solid var(--border);
}
.brand { font-weight: 700; letter-spacing: 0.02em; }
.status { color: var(--muted); font-size: 13px; }
.shell { max-width: 1120px; margin: 24px auto; padding: 0 20px; }
.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 20px;
}
pre {
  overflow: auto;
  max-height: 60vh;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 12px;
  font-size: 12px;
}
"#;

pub const APP_JS: &str = r#"(function () {
  async function hydrate() {
    const statusEl = document.getElementById("status-bar");
    const summaryEl = document.getElementById("summary");
    const preEl = document.getElementById("state-preview");
    try {
      const res = await fetch("/api/state");
      const data = await res.json();
      document.body.className = data.theme === "light" ? "theme-light" : "theme-dark";
      statusEl.textContent = data.status_message || "Ready";
      summaryEl.textContent = "Workspace: " + (data.workspace_dir || "");
      preEl.textContent = JSON.stringify({
        workspace_dir: data.workspace_dir,
        missing_project: data.missing_project,
        project_loaded: data.project_loaded,
        lang: data.lang ? data.lang.code : "en",
        theme: data.theme,
        shots: data.project && data.project.shots ? data.project.shots.length : 0,
        lines: data.project && data.project.lines ? data.project.lines.length : 0,
        rss_mib: data.rss_mib
      }, null, 2);
    } catch (err) {
      statusEl.textContent = "Error: " + err;
    }
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", hydrate);
  } else {
    hydrate();
  }
})();
"#;
