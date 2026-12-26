// The page runtime (client/js/dom.js) driven as the engine drives it, on app-shaped pages.
// Run: node tools/domtest.js   (prints DOMTEST PASS (n checks) or what failed)
"use strict";
const say = console.log.bind(console);  // the runtime replaces console (it captures the page's own)
require("../client/js/dom.js");
const G = globalThis;
let fails = 0, n = 0;
function ok(c, what) { n++; if (!c) { fails++; say("FAIL " + what); } else say("ok   " + what); }
const tick = () => new Promise(r => setImmediate(r));
async function pump(answer) {
  // the engine's loop: take the page's wants, answer its requests, until it is quiet
  let html = null, nav = null, alerts = [], log = [], reqs = [], pick = null, focus = null;
  for (let i = 0; i < 8; i++) {
    await tick();
    const s = JSON.parse(G.__h3_state());
    if (s.html) html = s.html; if (s.nav) nav = s.nav; alerts.push(...s.alerts); log.push(...s.log); if (s.pick) pick = s.pick; if (s.focus !== null && s.focus !== undefined) focus = s.focus;
    if (!s.requests.length) break;
    reqs.push(...s.requests);
    G.__h3_answer(JSON.stringify(s.requests.map(r => Object.assign({ id: r.id }, answer(r)))));
  }
  // plain: the page without the engine's own markers (data-j: an element's place in the document)
  return { html, plain: html ? html.replace(/ data-j="\d+"/g, "") : html, nav, alerts, log, reqs, pick, focus };
}
const jid = (html, text) => { const m = new RegExp('data-h3="([^"]*)"[^>]*>' + text).exec(html); if (!m) return null; return JSON.parse(m[1].replace(/&quot;/g, '"')).js; };
(async () => { try {
  // 1. Comms: a button's handler sends, then writes its status into the page
  G.__h3_load(JSON.stringify({ url: "/comms", now: 0, scripts: {}, html: `<!doctype html><html><body><main>
    <span id="sat-status">unknown</span>
    <button class="btn" onclick="satConnect()">Connect</button>
    <button id="drain" data-h3='{"send":[{"action":"/api/outbox/drain_now"}]}'>deliver now</button>
    <script>
    async function satConnect() { const r = await fetch('/api/sat/connect', {method: 'POST'}); const j = await r.json();
      document.getElementById('sat-status').textContent = j.connected ? 'connected' : 'failed'; }
    document.getElementById('drain').addEventListener('click', () => fetch('/api/outbox/drain_now', {method: 'POST'}));
    </script></main></body></html>` }));
  let r = await pump(() => ({ status: 200, body: "{}" }));
  const cid = jid(r.html, "Connect");
  ok(cid && r.plain.includes("unknown"), "comms: the page loads; Connect is marked for taps (its id in data-h3)");
  const dm = /data-h3="([^"]*)"[^>]*>deliver now/.exec(r.html);
  const dj = dm && JSON.parse(dm[1].replace(/&quot;/g, '"'));
  ok(dj && dj.js && dj.send, "comms: a control with the bridge's action and a handler keeps both in data-h3");
  G.__h3_click(cid);
  r = await pump(rq => rq.url === "/api/sat/connect" ? { status: 200, body: '{"connected": true}', ctype: "application/json" } : { status: 404, body: "" });
  ok(r.reqs.length === 1 && r.reqs[0].method === "POST" && r.reqs[0].url === "/api/sat/connect", "comms: the tap sends POST /api/sat/connect");
  ok(r.plain && r.plain.includes(">connected<"), "comms: the answer is written into the page (status: connected)");
  // 2. Library: typing fetches results and builds the list with innerHTML
  G.__h3_load(JSON.stringify({ url: "/library", now: 0, scripts: {}, html: `<html><body><input id="q" placeholder="search">
    <div id="list">none yet</div><script>
    const q = document.getElementById('q');
    q.addEventListener('input', async () => { const r = await fetch('/api/library/search?q=' + encodeURIComponent(q.value));
      const items = await r.json(); document.getElementById('list').innerHTML = items.map(i => '<div class="item">' + i.title + '</div>').join(''); });
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "[]" }));
  const qm = /<input[^>]*data-h3="([^"]*)"/.exec(r.html);
  const qjs = qm && JSON.parse(qm[1].replace(/&quot;/g, '"')).js;
  ok(qjs && JSON.parse(qm[1].replace(/&quot;/g, '"')).t === "field", "library: the search field is marked as watched by the page's scripts, as a field (typing reaches it)");
  G.__h3_input(JSON.stringify({ id: qjs, value: "hom3 deck" }));
  r = await pump(rq => ({ status: 200, body: JSON.stringify([{ title: "Deck spec" }, { title: "Deck BOM" }]) }));
  if (!r.html) say("   log:", JSON.stringify(r.log), "reqs:", JSON.stringify(r.reqs));
  ok(r.reqs[0] && r.reqs[0].url === "/api/library/search?q=hom3%20deck", "library: typing fetches /api/library/search?q=hom3%20deck");
  ok(!!r.plain && r.plain.includes('<div class="item">Deck spec</div><div class="item">Deck BOM</div>'), "library: the results are built into the page (innerHTML)");
  // 3. content built at DOMContentLoaded; a panel shown by classList and style; navigation; a timer
  G.__h3_load(JSON.stringify({ url: "/helm", now: 0, scripts: { "/static/js/helm.js": "document.addEventListener('DOMContentLoaded', () => { const ul = document.createElement('ul'); ['N','E','S'].forEach(d => { const li = document.createElement('li'); li.textContent = d; ul.appendChild(li); }); document.body.appendChild(ul); });" },
    html: `<html><body><div id="panel" class="drawer" style="display:none">hidden panel</div>
    <button onclick="document.getElementById('panel').style.display='block'; document.getElementById('panel').classList.add('open')">Open</button>
    <a href="/settings" onclick="event.preventDefault(); location.href='/settings?from=helm'">Settings</a>
    <span id="clock">-</span><script src="/static/js/helm.js"></script>
    <script>setTimeout(() => { document.getElementById('clock').textContent = 'tick'; }, 500);</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.plain.includes("<ul><li>N</li><li>E</li><li>S</li></ul>"), "helm: a static script builds content at DOMContentLoaded");
  G.__h3_click(jid(r.html, "Open"));
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.plain.includes('class="drawer open"') && r.plain.includes("display: block"), "helm: a tap shows the panel (classList, style)");
  G.__h3_click(jid(r.html, "Settings"));
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.nav === "/settings?from=helm", "helm: a handler navigates by location.href (default prevented)");
  // a checkbox the scripts watch: a tap flips it and its change handler runs
  G.__h3_load(JSON.stringify({ url: "/settings", now: 0, scripts: {}, html: `<html><body>
    <label><input type="checkbox" id="air" checked> airgap</label><span id="air-state">on</span><script>
    document.getElementById('air').addEventListener('change', e => { document.getElementById('air-state').textContent = e.target.checked ? 'on' : 'off'; });
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "" }));
  const cb = /<input[^>]*id="air"[^>]*data-h3="([^"]*)"/.exec(r.html);
  G.__h3_click(JSON.parse(cb[1].replace(/&quot;/g, '"')).js);
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.plain.includes(">off<") && !/<input[^>]*id="air"[^>]*checked/.test(r.html), "settings: a tap flips a checkbox and its change handler runs");
  G.__h3_load(JSON.stringify({ url: "/helm", now: 0, scripts: {}, html: `<html><body><span id="clock">-</span>
    <script>setTimeout(() => { document.getElementById('clock').textContent = 'tick'; }, 500);</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "" }));
  G.__h3_tick(600);
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.plain && r.plain.includes(">tick<"), "helm: a timer runs when its time comes");
  // ---- what the board's pages needed: observers, URL objects, XHR
  G.__h3_load(JSON.stringify({ url: "/dashboard", now: 0, scripts: {}, html: `<html><body><div id="fx"></div><span id="n">0</span><script>
    let seen = 0; new MutationObserver(recs => { recs.forEach(r => r.addedNodes.forEach(n => { if (n.tagName === 'I') seen++; })); document.documentElement.setAttribute('data-seen', String(seen)); }).observe(document.body, { childList: true, subtree: true });
    setTimeout(() => { document.getElementById('fx').appendChild(document.createElement('i')); }, 10);
    fetch(new URL('/api/ui/tab-visibility?x=1', window.location.origin)).then(r => r.text()).then(t => { document.getElementById('fx').setAttribute('data-t', t); });
    const x = new XMLHttpRequest(); x.open('GET', '/api/xhr'); x.onload = () => { document.getElementById('fx').setAttribute('data-x', x.responseText); }; x.send();
    </script></body></html>` }));
  r = await pump(rq => ({ status: 200, body: rq.url === "/api/xhr" ? "xhr-ok" : "tabs-ok" }));
  ok(r.reqs.some(q => q.url === "/api/ui/tab-visibility?x=1") && !r.reqs.some(q => /object/.test(q.url)), "a URL object fetches its address (not /[object Object])");
  ok(r.plain.includes('data-x="xhr-ok"') && r.plain.includes('data-t="tabs-ok"'), "XMLHttpRequest and fetch answers reach the page");
  G.__h3_tick(20); r = await pump(() => ({ status: 200, body: "" }));
  ok(r.plain.includes('data-seen="1"'), "a MutationObserver sees a node added (what hom3_gamer_fx.js waits for)");
  // ---- this device's address written out in full is a path here; a host that only starts like it is not this device
  G.__h3_load(JSON.stringify({ url: "/dashboard", now: 0, scripts: {}, html: `<html><body><script>
    fetch('http://127.0.0.1:8000/api/a'); fetch('http://localhost/api/b?x=1'); fetch('http://localhost.example.com/api/c'); fetch('http://127.0.0.1.example.com/api/d');
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.reqs.some(q => q.url === "/api/a") && r.reqs.some(q => q.url === "/api/b?x=1") && !r.reqs.some(q => q.url === "/api/c" || q.url === "/api/d"),
    "this device's own address in full is fetched as its path; localhost.example.com and 127.0.0.1.example.com are not taken for this device");
  // and one that changes what it watches stops, rather than freezing the engine
  G.__h3_load(JSON.stringify({ url: "/x", now: 0, scripts: {}, html: `<html><body><b id="m">0</b><script>
    new MutationObserver(() => { const m = document.getElementById('m'); m.textContent = String(+m.textContent + 1); }).observe(document.body, { childList: true, subtree: true, characterData: true });
    document.getElementById('m').textContent = '1';</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.log.some(l => /kept changing what it watches/.test(l)), "a MutationObserver that changes what it watches is stopped and said, not run forever");
  // ---- htmx, the app's own patterns, on the engine's subset
  let afterSwaps = 0;
  G.__h3_load(JSON.stringify({ url: "/comms", now: 0, scripts: {}, html: `<html><head><script src="https://unpkg.com/htmx.org@1.9.12"></script></head><body>
    <div id="vitals" hx-get="/partials/vitals" hx-trigger="load, every 2s">loading</div>
    <span id="count">0</span>
    <table><tr id="row1"><td>msg one</td><td><button hx-post="/api/messages/1/archive" hx-target="closest tr" hx-swap="outerHTML">Archive</button></td></tr></table>
    <input id="q" name="q" hx-get="/partials/search" hx-trigger="keyup changed delay:300ms" hx-target="#results"><div id="results"></div>
    <form id="f" hx-post="/api/note" hx-target="#saved"><input name="text" value="hello"><button type="submit">Save</button></form><div id="saved"></div>
    <button id="go" hx-post="/api/lock">Lock</button>
    <script>document.body.addEventListener('htmx:afterSwap', () => { window.__as = (window.__as || 0) + 1; document.body.setAttribute('data-as', String(window.__as)); });</script>
    </body></html>` }));
  r = await pump(rq => rq.url === "/partials/vitals" ? { status: 200, body: "<b>CPU 12%</b>" } : { status: 404, body: "" });
  const vq = r.reqs.find(q => q.url === "/partials/vitals");
  ok(vq && vq.headers["hx-request"] === "true" && r.plain.includes('<div id="vitals" hx-get="/partials/vitals" hx-trigger="load, every 2s"><b>CPU 12%</b></div>'), "htmx: a load region fetches with HX-Request and swaps its content");
  ok(!r.log.some(l => /not available/.test(l)), "htmx: the CDN script is the engine's own (nothing reported missing)");
  G.__h3_tick(2100); r = await pump(rq => ({ status: 200, body: "<b>CPU 30%</b>" }));
  ok(r.reqs.length === 1 && r.plain.includes("CPU 30%"), "htmx: every 2s polls again when its time comes");
  const btn = jid(r.html, "Archive");
  G.__h3_click(btn);
  r = await pump(rq => rq.url === "/api/messages/1/archive" ? { status: 200, body: '<tr id="row1"><td>archived</td></tr><span id="count" hx-swap-oob="true">1</span>' } : { status: 404, body: "" });
  ok(r.reqs[0] && r.reqs[0].method === "POST" && r.plain.includes('<tr id="row1"><td>archived</td></tr>') && r.plain.includes('<span id="count">1</span>') && /data-as="\d"/.test(r.html),
     "htmx: a button posts, its row is replaced (closest tr, outerHTML), the counter out of band, afterSwap heard");
  const qm2 = /<input id="q"[^>]*data-h3="([^"]*)"/.exec(r.html);
  G.__h3_input(JSON.stringify({ id: JSON.parse(qm2[1].replace(/&quot;/g, '"')).js, value: "sat" }));
  r = await pump(() => ({ status: 200, body: "" }));
  ok(r.reqs.length === 0, "htmx: typing waits for its delay");
  G.__h3_tick(2500); r = await pump(rq => rq.url.indexOf("/partials/search") === 0 ? { status: 200, body: "<li>sat modem</li>" } : { status: 200, body: "<b>CPU</b>" });
  ok(r.reqs.some(q => q.url === "/partials/search?q=sat") && r.plain.includes('<div id="results"><li>sat modem</li></div>'), "htmx: keyup changed delay:300ms searches with the field's value into #results");
  G.__h3_click(jid(r.html, "Save"));
  r = await pump(rq => rq.url === "/api/note" ? { status: 200, body: "saved: hello" } : { status: 200, body: "" });
  const nq = r.reqs.find(q => q.url === "/api/note");
  ok(nq && nq.method === "POST" && nq.body === "text=hello" && r.plain.includes('<div id="saved">saved: hello</div>'), "htmx: a form's submit button, tapped, posts its fields and swaps the answer");
  G.__h3_click(jid(r.html, "Lock"));
  r = await pump(rq => ({ status: 200, body: "", headers: { "hx-redirect": "/unlock" } }));
  ok(r.nav === "/unlock", "htmx: HX-Redirect navigates");
  // a switch: the checkbox hidden, the label drawn; a tap on the label works the checkbox
  G.__h3_load(JSON.stringify({ url: "/security", now: 0, scripts: {}, html: `<html><body>
    <label class="switch"><input type="checkbox" id="ag" style="display:none"><span class="slider"></span> AIRGAP</label><span id="agst">off</span>
    <script>document.getElementById('ag').addEventListener('change', e => { fetch('/api/security/airgap', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ on: e.target.checked }) });
      document.getElementById('agst').textContent = e.target.checked ? 'on' : 'off'; });</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  const lm = /<label class="switch"[^>]*data-h3="([^"]*)"/.exec(r.html);
  ok(!!lm, "a switch's label is a tap target when its hidden checkbox is watched");
  G.__h3_click(JSON.parse(lm[1].replace(/&quot;/g, '"')).js);
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.reqs[0] && r.reqs[0].url === "/api/security/airgap" && r.reqs[0].body === '{"on":true}' && r.plain.includes('>on<') && /<input type="checkbox" id="ag"[^>]*checked/.test(r.html),
     "a tap on the label flips the switch, its change handler posts {on:true}, the page shows it");
  // ---- a tap is a click on the element under the finger; every field types into the document
  G.__h3_load(JSON.stringify({ url: "/messages", now: 0, scripts: {}, html: `<html><body>
    <ul id="list"><li data-id="5">five</li><li data-id="7">seven</li></ul><span id="picked">-</span>
    <input id="msg" placeholder="message"><button id="send" onclick="send()">Send</button><div id="copy"></div>
    <script>
    document.getElementById('list').addEventListener('click', e => { const li = e.target.closest('li'); document.getElementById('picked').textContent = li ? li.dataset.id : 'none'; });
    function send() { fetch('/api/messages/send', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ text: document.getElementById('msg').value }) }); }
    document.getElementById('copy').setAttribute('data-html', document.getElementById('list').innerHTML);
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  const li7 = /<li data-id="7" data-j="(\d+)"/.exec(r.html);
  ok(!!li7, "every element carries its place in the document for the engine (data-j)");
  ok(/data-html="[^"]*five[^"]*"/.test(r.html) && !/data-html="[^"]*data-j/.test(r.html), "the HTML a script reads back is the page's own (no engine markers in innerHTML)");
  G.__h3_click(li7[1]);
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('<span id="picked">7</span>'), "a handler on a list sees which item was tapped (delegation)");
  const mf = /<input id="msg"[^>]*data-h3="([^"]*)"/.exec(r.html);
  const mj = mf && JSON.parse(mf[1].replace(/&quot;/g, '"'));
  ok(mj && mj.t === "field" && mj.js, "a field nobody watches still types into the document");
  G.__h3_input(JSON.stringify({ id: mj.js, value: "anchor at dawn" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  G.__h3_click(jid(r.html, "Send"));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.reqs[0] && r.reqs[0].url === "/api/messages/send" && r.reqs[0].body === '{"text":"anchor at dawn"}', "a button's script reads what was typed into that field");
  // ---- the Ingest dialog: a file from the chooser, sent by the page's own script as a browser would
  G.__h3_load(JSON.stringify({ url: "/library", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body>
    <div class="modal"><input type="file" id="ing-files" multiple><span id="ing-name">no file</span>
    <input id="ing-title" placeholder="title"><button id="ing-go" onclick="ingest()">Ingest</button></div>
    <button id="repl" onclick="openReplace()">Replace content</button><span id="repl-name">-</span>
    <script>
    document.getElementById('ing-files').addEventListener('change', e => { document.getElementById('ing-name').textContent = e.target.files.length ? e.target.files[0].name + ' ' + e.target.files[0].size : 'no file'; });
    async function ingest() { const fd = new FormData(); for (const f of document.getElementById('ing-files').files) fd.append('files', f);
      fd.append('title', document.getElementById('ing-title').value); const r = await fetch('/api/library/ingest', { method: 'POST', body: fd });
      document.getElementById('ing-name').textContent = (await r.json()).ok ? 'ingested' : 'failed'; }
    function openReplace() { let input = document.getElementById('replace-content-input');
      if (!input) { input = document.createElement('input'); input.type = 'file'; input.id = 'replace-content-input'; input.style.display = 'none';
        input.onchange = () => { document.getElementById('repl-name').textContent = input.files[0].name; }; document.body.appendChild(input); }
      input.click(); }
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  const fin = /<input type="file" id="ing-files"[^>]*data-(?:j="(\d+)"|h3="([^"]*)")/.exec(r.html);
  const fid = fin && (fin[1] || JSON.parse(fin[2].replace(/&quot;/g, '"')).js);
  G.__h3_click(fid);
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.pick === fid, "ingest: a tap on the file input asks the engine's chooser for it");
  G.__h3_file(JSON.stringify({ id: fid, name: "deck-spec.pdf", size: 48213, path: "/media/usb1/docs/deck-spec.pdf" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('<span id="ing-name">deck-spec.pdf 48213</span>'), "ingest: the chosen file is in input.files (its name and size), and change is heard");
  const tin = /<input id="ing-title"[^>]*data-h3="([^"]*)"/.exec(r.html);
  G.__h3_input(JSON.stringify({ id: JSON.parse(tin[1].replace(/&quot;/g, '"')).js, value: "Deck spec" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  G.__h3_click(jid(r.html, "Ingest"));
  r = await pump(rq => rq.url === "/api/library/ingest" ? { status: 200, body: '{"ok": true}' } : { status: 200, body: "{}" });
  const up = r.reqs.find(q => q.url === "/api/library/ingest");
  const parts = up && up.enc === "multipart" ? JSON.parse(up.body).parts : [];
  ok(up && up.method === "POST" && parts.length === 2 && parts[0].n === "files" && parts[0].fn === "deck-spec.pdf" && parts[0].path === "/media/usb1/docs/deck-spec.pdf"
     && parts[1].n === "title" && parts[1].v === "Deck spec" && r.plain.includes('>ingested<'),
     "ingest: the script's FormData goes as multipart (the file by where the chooser found it, the title beside it) and its answer is shown");
  G.__h3_click(jid(r.html, "Replace content"));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(!!r.pick && r.pick !== fid, "an input made by the script and clicked by it (library_reader's replace) asks the chooser");
  G.__h3_file(JSON.stringify({ id: r.pick, name: "edited.docx", size: 900, path: "/media/usb1/edited.docx" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('<span id="repl-name">edited.docx</span>'), "that input's onchange runs with the chosen file");
  // ---- scripts that stopped at a missing browser object go on; an error says where it is
  G.__h3_load(JSON.stringify({ url: "/arcade", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><canvas id="c" width="320" height="200"></canvas><div id="o">-</div>
    <script>const g = document.getElementById('c').getContext('2d'); g.fillStyle = '#0f0'; g.fillRect(0, 0, 10, 10); g.beginPath(); g.arc(5, 5, 3, 0, 6.28); g.fill();
      const ac = new (window.AudioContext || window.webkitAudioContext)(); const osc = ac.createOscillator(); osc.connect(ac.destination); osc.frequency.setValueAtTime(440, ac.currentTime); osc.start();
      const ws = new WebSocket('ws://127.0.0.1:8000/live'); ws.onclose = () => { document.getElementById('o').setAttribute('data-ws', 'closed'); };
      document.getElementById('o').textContent = [document.getElementById('c').width, window.innerWidth, matchMedia('(max-width: 768px)').matches, matchMedia('(min-width: 900px)').matches, document.getElementById('c').getContext('webgl2')].join(' ');</script>
    <script>startTheGameThatIsNotThere();</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('>320 615 true false </div>') || r.plain.includes('>320 615 true false<'), "a script drawing on a canvas and starting sound runs on; the window is this screen's page (615 wide), width queries answer");
  ok(r.log.some(l => /inline script 2 of the page/.test(l) && /startTheGameThatIsNotThere|not defined|not a function/.test(l)), "an error names the script it is in (inline script 2 of the page)");
  G.__h3_tick(5); r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.html && r.html.includes('data-ws="closed"'), "a socket with nothing to reach says it is closed");
  // ---- a dropdown: a tap moves to its next choice in the document, and the page hears of it
  G.__h3_load(JSON.stringify({ url: "/research", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body>
    <select id="rng"><option value="1d">1 day</option><option value="5d" selected>5 days</option><option value="1m">1 month</option></select><span id="rv">5d</span>
    <script>document.getElementById('rng').addEventListener('change', e => { document.getElementById('rv').textContent = e.target.value; fetch('/api/research/range?r=' + e.target.value); });</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  const sm = /<select id="rng"[^>]*data-(?:j="(\d+)"|h3="([^"]*)")/.exec(r.html);
  G.__h3_click(sm[1] || JSON.parse(sm[2].replace(/&quot;/g, '"')).js);
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('<span id="rv">1m</span>') && r.reqs.some(q => q.url === "/api/research/range?r=1m") && /<option value="1m" selected/.test(r.html) && !/<option value="5d" selected/.test(r.html),
     "a dropdown tap moves to its next choice, the page's change handler runs with it, and the page shows it");
  // ---- the field with the keyboard: focus, keys as a browser delivers them, Enter, leaving it
  G.__h3_load(JSON.stringify({ url: "/sales", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body>
    <form id="lead" action="/api/sales/lead" method="post"><input id="nm" name="name" placeholder="name" maxlength="6"><button type="submit">Add</button></form>
    <input id="chat" placeholder="message" value="o"><div id="sent">-</div><div id="ev">-</div><div id="chg">-</div>
    <textarea id="note"></textarea>
    <button id="new" onclick="document.getElementById('note').focus()">New note</button>
    <script>
    const ev = [], c = document.getElementById('chat');
    ['focus', 'blur', 'keydown', 'input', 'keyup', 'change', 'click'].forEach(t => c.addEventListener(t, e => { ev.push(t + (e.key ? ':' + e.key : '')); document.getElementById('ev').textContent = ev.join(' '); }));
    c.addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); document.getElementById('sent').textContent = c.value; c.value = ''; } });
    document.getElementById('nm').addEventListener('change', e => { document.getElementById('chg').textContent = 'name=' + e.target.value; });
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  // an element by its text, whether it carries only its place (data-j) or more (data-h3)
  const jany = (html, text) => { const m = new RegExp('data-(?:j="(\\d+)"|h3="([^"]*)")[^>]*>' + text).exec(html); return m ? (m[1] || JSON.parse(m[2].replace(/&quot;/g, '"')).js) : null; };
  const fj = (html, id) => { const m = new RegExp('<(?:input|textarea) id="' + id + '"[^>]*data-h3="([^"]*)"').exec(html); return m ? JSON.parse(m[1].replace(/&quot;/g, '"')).js : null; };
  const chat = fj(r.html, "chat"), nm = fj(r.html, "nm"), note = fj(r.html, "note");
  ok(chat && nm && note && !/data-focus/.test(r.html), "fields are marked for the keyboard; none has it before a tap");
  G.__h3_focus(JSON.stringify({ id: chat, tap: true }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(/<input id="chat"[^>]*data-focus="1"/.test(r.html) && r.plain.includes('<div id="ev">focus click</div>'), "a tap on a field gives it the keyboard: it is marked, its focus and click handlers run");
  G.__h3_key(JSON.stringify({ id: chat, key: "h" })); G.__h3_key(JSON.stringify({ id: chat, key: "i" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(/<input id="chat"[^>]*value="ohi"/.test(r.html) && r.plain.includes("keydown:h input keyup:h keydown:i input keyup:i"), "typing adds to what the field holds (o + hi); keydown, input and keyup reach the page with the key");
  G.__h3_key(JSON.stringify({ id: chat, key: "back" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(/<input id="chat"[^>]*value="oh"/.test(r.html) && r.plain.includes("keydown:Backspace input keyup:Backspace"), "Backspace takes the last character away");
  G.__h3_key(JSON.stringify({ id: chat, key: "enter" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('<div id="sent">oh</div>') && /<input id="chat"[^>]*data-focus="1"/.test(r.html) && r.focus === null && r.reqs.length === 0, "Enter the page's own handler takes (a message box that sends): it runs, the field keeps the keyboard, nothing else is sent");
  G.__h3_focus(JSON.stringify({ id: nm }));
  for (const ch of "Deckard") G.__h3_key(JSON.stringify({ id: nm, key: ch }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(/<input id="nm"[^>]*value="Deckar"/.test(r.html) && /<input id="nm"[^>]*data-focus="1"/.test(r.html) && !/<input id="chat"[^>]*data-focus/.test(r.html) && r.plain.includes(" blur"), "the keyboard moves to another field (the first hears blur); maxlength holds the text to 6");
  G.__h3_key(JSON.stringify({ id: nm, key: "enter" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.reqs.some(q => q.method === "POST" && q.url === "/api/sales/lead" && /name=Deckar/.test(q.body || "")) && r.focus === "" && r.plain.includes('<div id="chg">name=Deckar</div>') && !/data-focus/.test(r.html), "Enter in a form's one-line field sends the form (name=Deckar), its change handler runs, and the keyboard is given back");
  G.__h3_click(jid(r.html, "New note"));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.focus === note && /<textarea id="note"[^>]*data-focus="1"/.test(r.html), "a script that focuses a field while a tap is handled (New note) gives that field the keyboard");
  G.__h3_key(JSON.stringify({ id: note, key: "a" })); G.__h3_key(JSON.stringify({ id: note, key: "enter" })); G.__h3_key(JSON.stringify({ id: note, key: "b" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(/<textarea id="note"[^>]*data-focus="1"[^>]*>a\nb<\/textarea>/.test(r.html) || /<textarea id="note"[^>]*>a\nb<\/textarea>/.test(r.html), "Enter in a text area is a new line and the keyboard stays");
  G.__h3_click(jany(r.html, "Add"));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.focus === "" && !/data-focus/.test(r.html), "a tap on a button leaves the field that had the keyboard (the keyboard is given back)");
  G.__h3_focus(JSON.stringify({ id: chat }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  G.__h3_focus(JSON.stringify({ id: "" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.html && !/data-focus/.test(r.html), "a tap away takes the keyboard back: no field is marked");
  G.__h3_load(JSON.stringify({ url: "/menu", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><div id="menu"><button id="in">inside</button></div><button id="outb">outside</button><span id="o">open</span>
    <script>document.addEventListener('click', e => { if (!document.getElementById('menu').contains(e.target)) document.getElementById('o').textContent = 'closed'; });</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  G.__h3_click(jany(r.html, "inside")); r = await pump(() => ({ status: 200, body: "{}" }));
  const stillOpen = !r.html || r.plain.includes('<span id="o">open</span>');
  r = await pump(() => ({ status: 200, body: "{}" }));
  G.__h3_load(JSON.stringify({ url: "/menu", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><div id="menu"><button id="in">inside</button></div><button id="outb">outside</button><span id="o">open</span>
    <script>document.addEventListener('click', e => { if (!document.getElementById('menu').contains(e.target)) document.getElementById('o').textContent = 'closed'; });</script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  G.__h3_click(jany(r.html, "outside")); r = await pump(() => ({ status: 200, body: "{}" }));
  ok(stillOpen && r.plain.includes('<span id="o">closed</span>') && !r.log.some(l => /not a function/.test(l)), "a click-outside handler (menu.contains) keeps the menu on a tap inside and closes it on a tap outside");
  G.__h3_load(JSON.stringify({ url: "/t", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><input id="a" value="x"></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  const aj = fj(r.html, "a");
  G.__h3_focus(JSON.stringify({ id: aj })); G.__h3_key(JSON.stringify({ id: aj, key: "left" })); G.__h3_key(JSON.stringify({ id: aj, key: "." })); G.__h3_key(JSON.stringify({ id: aj, key: "\u00e9" }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(/<input id="a"[^>]*value="x.\u00e9"/.test(r.html), "a named key (left) is never typed into the field as its name; punctuation and accented letters are");
  ok(G.__h3_key(JSON.stringify({ id: "99999", key: "x" })) === "gone", "a key for a field that is no longer in the page says so");
  // ---- a slider a script builds, its bounds given as properties (the app's Interface scale): they
  // reach the page as attributes, so the engine draws and steps it between them
  G.__h3_load(JSON.stringify({ url: "/sl", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><div id="host"></div><script>
    var r = document.createElement('input'); r.type = 'range'; r.min = '0.75'; r.max = '1.5'; r.step = '0.05'; r.value = '1'; r.id = 'sc';
    var a = document.createElement('a'); a.target = '_blank'; a.download = 'x.txt'; a.tabIndex = 3; a.id = 'lk'; a.textContent = 'link';
    var i = document.createElement('input'); i.maxLength = 4; i.pattern = '[0-9]*'; i.inputMode = 'numeric'; i.autofocus = true; i.id = 'pin';
    var h = document.getElementById('host'); h.appendChild(r); h.appendChild(a); h.appendChild(i);
    window.seen = [r.min, r.max, r.step, r.value, a.target, a.tabIndex, i.maxLength, i.inputMode, i.autofocus, document.createElement('div').tabIndex, document.createElement('input').maxLength].join('|');
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  const slm = /<input[^>]*id="sc"[^>]*>/.exec(r.html), sld = /data-h3="([^"]*)"[^>]*id="sc"|id="sc"[^>]*data-h3="([^"]*)"/.exec(r.html);
  const slh = sld && JSON.parse((sld[1] || sld[2]).replace(/&quot;/g, '"'));
  ok(slm && /min="0.75"/.test(slm[0]) && /max="1.5"/.test(slm[0]) && /step="0.05"/.test(slm[0]) && /value="1"/.test(slm[0]) && slh && slh.t === "range" && slh.min === 0.75 && slh.max === 1.5 && slh.step === 0.05
     && G.seen === "0.75|1.5|0.05|1|_blank|3|4|numeric|true|-1|-1" && /<a[^>]*target="_blank"[^>]*download="x.txt"[^>]*tabindex="3"/.test(r.html) && /<input[^>]*maxlength="4"[^>]*pattern="\[0-9\]\*"[^>]*inputmode="numeric"[^>]*autofocus/.test(r.html),
     "attributes written as properties reach the page: a script-built slider's min, max and step (so it runs between them), a link's target, a field's maxLength, pattern and inputMode");
  // ---- a canvas the page draws on: its drawing as the game frame's commands, the frame's events
  G.__h3_load(JSON.stringify({ url: "/arcade", now: 0, vw: 615, vh: 985, scripts: { "/static/late.js": "window.order.push('late');" }, html: `<html><head><script src="/static/late.js" defer></script></head><body>
    <span id="sc">-</span><canvas id="cv" width="640" height="640"></canvas><script>
    window.order = ['inline'];
    var cv = document.getElementById('cv'), c = cv.getContext('2d'), dir = 0, hit = '';
    window.addEventListener('keydown', function (e) { if (e.key === 'ArrowUp') { dir = 1; e.preventDefault(); } });
    cv.addEventListener('click', function (e) { var r = cv.getBoundingClientRect(); hit = Math.round((e.clientX - r.left) * (cv.width / r.width)) + ',' + Math.round((e.clientY - r.top) * (cv.height / r.height)); });
    function frame() { c.fillStyle = '#0a0f0d'; c.fillRect(0, 0, cv.width, cv.height); c.fillStyle = 'rgba(159,199,176,.35)'; c.fillRect(10, 20, 30, 40);
      c.strokeStyle = '#9fc7b0'; c.beginPath(); c.arc(100, 100, 20, 0, 7); c.stroke(); c.save(); c.translate(300, 300); c.rotate(0.5); c.beginPath(); c.moveTo(10, 0); c.lineTo(-7, -6); c.lineTo(-7, 6); c.closePath(); c.fill(); c.restore();
      c.font = 'bold 18px monospace'; c.textAlign = 'center'; c.fillText('score ' + dir, 320, 50);
      document.getElementById('sc').textContent = dir + '|' + hit + '|' + (window.prompt('initials', 'AAA') || '') + '|' + window.order.join(',');
      requestAnimationFrame(frame); }
    requestAnimationFrame(frame);
    </script></body></html>` }));
  G.__h3_tick("16"); let cst = JSON.parse(G.__h3_state());
  const cv0 = (cst.cv || [])[0] || {}, cl = String(cv0.c || "").split("\n");
  ok(cv0.w === 640 && cv0.h === 640 && cv0.k === 0 && cl[0] === "R 0 0 640 640 0a0f0dff" && cl[1] === "R 10 20 30 40 9fc7b059", "what a page draws on a canvas is recorded as the game frame's commands (its size, a filled and a see-through rectangle; no pad over a canvas that takes taps itself, though the page listens for keys)");
  ok(cl.filter(l => /^O 9fc7b0ff 1 0 \d+ 120 100 /.test(l)).length === 1 && cl.some(l => l.startsWith("P 9fc7b059 1 3 308.78 304.79 ")) && cl.some(l => l === "T 320 50 18 9fc7b059 center alphabetic bold score 0"), "a stroked circle is one line command with its points, a rotated triangle a polygon in its turned place, text keeps its size, alignment and weight");
  ok(/<canvas id="cv"[^>]*data-cv="\d+"/.test(cst.html || ""), "the canvas carries its number for the layout (data-cv)");
  G.__h3_game(JSON.stringify({ id: cv0.j, ev: JSON.stringify({ type: "resize", rect: { x: 20, y: 100, w: 320, h: 320 } }) }));
  G.__h3_game(JSON.stringify({ id: cv0.j, ev: JSON.stringify({ type: "keydown", key: "up" }) }));
  G.__h3_game(JSON.stringify({ id: cv0.j, ev: JSON.stringify({ type: "start", x: 180, y: 392, id: 0, tap: false }) }));
  G.__h3_game(JSON.stringify({ id: cv0.j, ev: JSON.stringify({ type: "end", x: 180, y: 392, id: 0, tap: true }) }));
  G.__h3_tick("32"); cst = JSON.parse(G.__h3_state());
  ok(/<span id="sc"[^>]*>1\|320,584\|AAA\|inline,late<\/span>/.test(cst.html || ""), "a key from the frame reaches the page's window listener; a tap is a click at the right place on the canvas; prompt answers with the page's default; a deferred script file runs after the inline ones");

  // ---- frames caught up; a canvas nobody shows goes quiet; storage kept; media answers
  G.__h3_load(JSON.stringify({ url: "/fx", now: 0, vw: 615, vh: 985, scripts: {}, store: JSON.stringify({ "hom3_library_expanded": "1" }), session: JSON.stringify({ seen: "yes" }), html: `<html><body><span id="o">-</span><canvas id="bg" width="100" height="100"></canvas><script>
    var n = 0, c = document.getElementById('bg').getContext('2d');
    function f(t) { n++; c.clearRect(0, 0, 100, 100); c.fillStyle = 'hsla(350,95%,60%,0.5)'; c.beginPath(); c.arc(50, 50, 4, 0, 6.2832); c.fill(); requestAnimationFrame(f); }
    requestAnimationFrame(f);
    var mm = [matchMedia('(prefers-reduced-motion: reduce)').matches, matchMedia('(pointer: coarse)').matches, matchMedia('(hover: hover)').matches, matchMedia('(max-width: 700px)').matches];
    document.getElementById('o').textContent = [localStorage.getItem('hom3_library_expanded'), sessionStorage.getItem('seen'), localStorage.getItem('seen'), mm.join(',')].join('|');
    localStorage.setItem('h3.motion', 'reduce'); sessionStorage.setItem('tab', '2');
    </script></body></html>` }));
  let fst = JSON.parse(G.__h3_state());
  ok(/<span id="o"[^>]*>1\|yes\|\|true,true,false,true<\/span>/.test(fst.html || ""), "local storage and session storage arrive as the engine kept them, apart from each other; the page is told reduced motion, a coarse pointer, no hover, and its width");
  ok(JSON.parse(fst.store || "{}")["h3.motion"] === "reduce" && JSON.parse(fst.store)["hom3_library_expanded"] === "1" && JSON.parse(fst.session || "{}").tab === "2", "what the page stored goes back to the engine whole, when it changed");
  G.__h3_tick("16"); fst = JSON.parse(G.__h3_state());
  const fc = String(((fst.cv || [])[0] || {}).c || "");
  ok(fc.split("\n")[0] === "C 0 0 100 100" && /^P fa3858(7f|80) 1 \d+ /m.test(fc) && !fst.store, "a clear and an hsla fill are recorded; storage is not sent again when nothing changed");
  G.__h3_tick("80"); fst = JSON.parse(G.__h3_state());
  ok(String(((fst.cv || [])[0] || {}).c || "").split("\n").filter(l => l[0] === "C").length === 1, "frames that fell due while the screen was slow run in one turn, and only the last full repaint is sent");
  let quiet = 0, heard = 0;
  for (let i = 0; i < 200; i++) { G.__h3_tick(String(100 + i * 16)); const z = JSON.parse(G.__h3_state()); if (z.cv) heard++; else quiet++; }
  ok(heard < 60 && quiet > 140, "a canvas the engine never shows stops being sent after a while (and is tried again now and then): " + heard + " of 200");

  // ---- what a fetch sends: the page's own content type; a chosen file as the whole body
  G.__h3_load(JSON.stringify({ url: "/arcade", now: 0, vw: 615, vh: 985, scripts: { "/static/once.js": "window.ran = (window.ran || 0) + 1;" }, html: `<html><body><input type="file" id="f"><span id="o">-</span>
    <script src="/static/once.js"></script><script>
    fetch('/api/arcade/score', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body: 'game=wormie&name=AAA&score=30' });
    fetch('/api/x', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ a: 1 }) });
    fetch('/api/y', { method: 'POST', body: 'plain words' });
    document.getElementById('f').addEventListener('change', function () { fetch('/api/media/upload', { method: 'POST', headers: { 'x-filename': this.files[0].name }, body: this.files[0] }); });
    var again = document.querySelector('script[src]').cloneNode(true); document.body.appendChild(again);
    document.getElementById('o').textContent = String(window.ran);
    </script></body></html>` }));
  let fq2 = JSON.parse(G.__h3_state());
  const encOf2 = u => ((fq2.requests || []).find(q => q.url === u) || {}).enc;
  ok(encOf2("/api/arcade/score") === "form" && encOf2("/api/x") === "json" && encOf2("/api/y") === "text", "a string body is sent as the kind the page's own Content-Type names: a form, JSON, or plain text");
  ok(!(fq2.requests || []).some(q => q.url === "/static/once.js") && /<span id="o"[^>]*>1<\/span>/.test(fq2.html || ""), "a copy (cloneNode) of a script that has run does not run again when it is put in the page");
  const upId2 = (/<input type="file" id="f"[^>]*data-h3="\{&quot;js&quot;:&quot;(\d+)&quot;[^"]*"/.exec(fq2.html || "") || /id="f"[^>]*data-j="(\d+)"/.exec(fq2.html || "") || [])[1];
  G.__h3_file(JSON.stringify({ id: upId2, name: "game.gb", size: 32768, path: "/media/usb1/game.gb" }));
  fq2 = JSON.parse(G.__h3_state());
  const upReq = (fq2.requests || []).find(q => q.url === "/api/media/upload") || {};
  ok(upReq.enc === "file" && upReq.body === "/media/usb1/game.gb" && (upReq.headers || {})["x-filename"] === "game.gb", "a chosen file given as a request's whole body is sent as that file (by where the chooser found it), with the page's own headers");

  // ---- who the page is told it runs on; real input is trusted, a script's own event is not
  G.__h3_load(JSON.stringify({ url: "/t", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><button id="b">go</button><span id="o">-</span><script>
    var seen = [];
    document.addEventListener('keydown', function (e) { seen.push('key:' + (e.isTrusted === true)); document.getElementById('o').textContent = seen.join(' '); }, true);
    document.getElementById('b').addEventListener('click', function (e) { seen.push('click:' + (e.isTrusted === true)); document.getElementById('o').textContent = seen.join(' '); });
    document.dispatchEvent(new Event('keydown', { bubbles: true }));
    seen.push(/HOM3Deck/.test(navigator.userAgent) + ',' + navigator.maxTouchPoints);
    document.getElementById('o').textContent = seen.join(' ');
    </script></body></html>` }));
  let tq = JSON.parse(G.__h3_state());
  const tb = (/<button id="b"[^>]*data-h3="\{&quot;js&quot;:&quot;(\d+)&quot;/.exec(tq.html || "") || [])[1];
  G.__h3_click(tb);
  G.__h3_game(JSON.stringify({ id: "0", ev: JSON.stringify({ type: "keydown", key: "a" }) }));
  tq = JSON.parse(G.__h3_state());
  ok(/<span id="o"[^>]*>key:false true,5 click:true key:true<\/span>/.test(tq.html || ""), "a tap and a key the engine hands over are trusted events (isTrusted), one a script makes for itself is not; the page is told it runs on a HOM3 Deck with touch");

  // ---- scripts the page adds while it runs; a trailing slash in HTML
  G.__h3_load(JSON.stringify({ url: "/settings", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><head></head><body><main id="m"><div id="wrap" /><p id="in">inside</p></main><svg><path d="M0 0"/><circle r="2"/></svg><span id="st">-</span>
    <script>
    window.order = [];
    const s = document.createElement('script'); s.src = '/static/overlay/boot.js';
    s.onload = () => { window.order.push('onload'); document.getElementById('st').textContent = window.order.join(' '); };
    document.head.appendChild(s);
    const i = document.createElement('script'); i.textContent = "window.order.push('inline');";
    document.body.appendChild(i);
    const d = document.createElement('div'); d.innerHTML = '<script>window.order.push("markup");<\\/script>'; document.body.appendChild(d);
    </script></body></html>` }));
  r = await pump(q => ({ status: 200, body: "window.order.push('file');", headers: { "content-type": "application/javascript" } }));
  if (!/inline file onload/.test(r.plain || "")) r = Object.assign(await pump(() => ({ status: 200, body: "{}" })), { reqs: r.reqs });
  ok(r.reqs.some(q => q.url === "/static/overlay/boot.js") && r.plain.includes('<span id="st">inline file onload</span>'), "a script file the page adds while it runs is fetched and run and its onload fires; an inline one runs at once; one that arrives as markup does not");
  ok(/<div id="wrap"><p id="in">inside<\/p><\/div>/.test(r.plain) && /<svg><path d="M0 0"><\/path><circle r="2"><\/circle><\/svg>/.test(r.plain), "a trailing slash does not close an HTML element (<div /> holds what follows, as in a browser); inside svg it does");
  // ---- templates, dialogs, a server-named swap
  G.__h3_load(JSON.stringify({ url: "/lib", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><main id="m"><div id="slot"></div></main>
    <template id="row"><li class="row"><b></b> item</li></template><ul id="list"></ul>
    <dialog id="dlg"><form method="dialog"><input name="t"><button id="cancel" value="no">Cancel</button></form></dialog><span id="st">-</span>
    <button id="open" onclick="document.getElementById('dlg').showModal()">Ingest</button>
    <script>
    const tp = document.getElementById('row');
    for (const n of ['a', 'b']) { const li = tp.content.cloneNode(true); li.querySelector('b').textContent = n; document.getElementById('list').appendChild(li); }
    const t2 = document.createElement('template'); t2.innerHTML = '<section class="card appearance">fragment</section>';
    document.getElementById('slot').replaceWith(t2.content.firstElementChild);
    document.getElementById('dlg').addEventListener('close', e => { document.getElementById('st').textContent = 'closed'; });
    </script></body></html>` }));
  r = await pump(() => ({ status: 200, body: "{}" }));
  ok(r.plain.includes('<ul id="list"><li class="row"><b>a</b> item</li><li class="row"><b>b</b> item</li></ul>') && r.plain.includes('<main id="m"><section class="card appearance">fragment</section></main>') && !r.log.some(l => /error/i.test(l)),
     "a template's content is cloned into the page (two rows), and a fragment built in a template replaces its placeholder with no wrapper left");
  G.__h3_click(jany(r.html, "Ingest")); r = await pump(() => ({ status: 200, body: "{}" }));
  const opened = /<dialog id="dlg"[^>]* open/.test(r.html);
  G.__h3_click(jany(r.html, "Cancel")); r = await pump(() => ({ status: 200, body: "{}" }));
  ok(opened && !/<dialog id="dlg"[^>]* open/.test(r.html) && r.plain.includes('<span id="st">closed</span>') && r.reqs.length === 0 && !r.nav,
     "a dialog opens when asked; Cancel in its form (method=dialog) closes it, its close handler runs, and nothing is sent");
  G.__h3_load(JSON.stringify({ url: "/s", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><main id="m"><div id="ph" hx-get="/frag" hx-trigger="load"></div><p id="keep">keep</p></main></body></html>` }));
  r = await pump(q => ({ status: 200, body: '<section class="appearance">A</section>', headers: { "content-type": "text/html", "hx-reswap": "outerHTML" } }));
  ok(/<main id="m"><section class="appearance">A<\/section><p id="keep">keep<\/p><\/main>/.test(r.plain || ""), "a swap the server names (HX-Reswap: outerHTML) replaces the placeholder: no wrapper is left around the fragment");
  // ---- measuring: the engine tells where it laid each element out (panel px; 1.3 per CSS px here)
  // an element's place in the document: data-j, or the "js" of data-h3 when the page listens to it
  const jof = (html, id) => { const m = new RegExp('id="' + id + '"[^>]*data-(?:j="(\\d+)"|h3="\\{&quot;js&quot;:&quot;(\\d+)&quot;)').exec(html || ""); return m ? (m[1] || m[2]) : undefined; };
  const SCROLL_END = 1 << 30;
  G.__h3_load(JSON.stringify({ url: "/g", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><div id="box" style="width:200px">box</div>
    <div id="log" style="height:60px;overflow:auto"><p>a</p><p>b</p><p>c</p></div><span id="o">-</span><span id="sc">-</span><span id="rz">-</span><script>
    var o = document.getElementById('o'), b = document.getElementById('box'), l = document.getElementById('log'), early = b.getBoundingClientRect().width;
    l.scrollTop = l.scrollHeight;
    l.addEventListener('scroll', function () { document.getElementById('sc').textContent = 'log at ' + l.scrollTop; });
    window.addEventListener('resize', function () { document.getElementById('rz').textContent = 'resize ' + b.offsetWidth; });
    new ResizeObserver(function (es) { o.textContent = 'ro ' + es.map(function (e) { return Math.round(e.contentRect.width) + 'x' + Math.round(e.contentRect.height); }).join(',') + ' early ' + early; }).observe(b);
    </script></body></html>` }));
  let gs = JSON.parse(G.__h3_state());
  const bj = jof(gs.html, "box"), lj = jof(gs.html, "log");
  ok(bj && lj && (gs.scroll || []).some(q => q[0] === lj && q[1] === -1 && q[2] === SCROLL_END), "a box a script scrolls to its scrollHeight before the page is laid out asks the engine for its end");
  G.__h3_geom(JSON.stringify({ sc: 1.3, sy: 0, h: 1300, vw: 800, vh: 1280, r: [+bj, 52, 26, 260, 104, 0, +lj, 13, 200, 520, 78, 0], s: [+lj, 0, 117, 0, 117] }));
  gs = JSON.parse(G.__h3_state());
  const br = G.document.getElementById("box").getBoundingClientRect();
  ok(br.left === 40 && br.top === 20 && br.width === 200 && br.height === 80 && G.document.getElementById("box").offsetWidth === 200 && G.document.getElementById("log").clientHeight === 60,
     "an element measures where the engine laid it out (40,20 200x80 in CSS px; the log 60 high)");
  ok(/<span id="o"[^>]*>ro 200x80 early 0<\/span>/.test(gs.html || "") && /<span id="rz"[^>]*>resize 200<\/span>/.test(gs.html || ""),
     "a ResizeObserver hears the box's size once it is laid out; a page that measured too early (0) hears resize when sizes are known");
  ok(G.document.getElementById("log").scrollTop === 90 && /log at 90/.test(gs.html || ""), "the log is at its end (90 of 90) and its scroll listener heard it");
  // ---- a tab brought into view before the page is laid out: done at the first layout
  G.__h3_load(JSON.stringify({ url: "/t", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><div id="strip" style="display:flex;overflow-x:auto;width:300px"><a id="a1">one</a><a id="a2">two</a><a id="a3">three</a><a id="a4">four</a><a id="a5">five</a></div><script>
    document.getElementById('a5').scrollIntoView({ inline: 'center', block: 'nearest' });
    </script></body></html>` }));
  gs = JSON.parse(G.__h3_state());
  const sj = jof(gs.html, "strip"), rr = [];
  ok(sj && !(gs.scroll || []).length, "scrollIntoView before the page is laid out waits (nothing to ask yet)");
  for (let i = 1; i <= 5; i++) rr.push(+jof(gs.html, "a" + i), 13 + (i - 1) * 156, 13, 156, 39, 0);
  G.__h3_geom(JSON.stringify({ sc: 1.3, sy: 0, h: 1300, vw: 800, vh: 1280, r: [+sj, 13, 13, 390, 39, 0].concat(rr), s: [+sj, 390, 0, 0, 0] }));
  gs = JSON.parse(G.__h3_state());
  ok((gs.scroll || []).some(q => q[0] === sj && q[1] === SCROLL_END), "at the first layout the strip is asked to bring 'five' into view (its end)");
  // ---- a drag: the finger reaches a page that listens for it, in CSS px
  G.__h3_load(JSON.stringify({ url: "/p", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><div id="h" style="width:100px;height:60px">drag</div><span id="po">-</span><script>
    var h = document.getElementById('h'), x0 = 0, n = 0, po = document.getElementById('po');
    h.addEventListener('pointerdown', function (e) { x0 = e.clientX; h.setPointerCapture(e.pointerId); po.textContent = 'down ' + e.pointerType + ' ' + h.hasPointerCapture(e.pointerId); });
    h.addEventListener('pointermove', function (e) { n++; e.preventDefault(); po.textContent = 'move ' + n + ' dx ' + Math.round(e.clientX - x0); });
    h.addEventListener('pointerup', function (e) { po.textContent = 'up after ' + n + ' dx ' + Math.round(e.clientX - x0); });
    </script></body></html>` }));
  gs = JSON.parse(G.__h3_state());
  const hj = jof(gs.html, "h");
  G.__h3_geom(JSON.stringify({ sc: 1.3, sy: 0, h: 1300, vw: 800, vh: 1280, r: [+hj, 13, 13, 130, 78, 0], s: [] }));
  const pd = G.__h3_ptr(JSON.stringify({ t: "down", x: 60, y: 50 })), pm = G.__h3_ptr(JSON.stringify({ t: "move", x: 99, y: 50 }));
  G.__h3_ptr(JSON.stringify({ t: "move", x: 190, y: 52 }));
  const pu = G.__h3_ptr(JSON.stringify({ t: "up", x: 190, y: 52 }));
  const ps = JSON.parse(G.__h3_state());
  ok(gs.ptr === 1 && pd === "1" && pm === "1" && pu === "1" && /<span id="po"[^>]*>up after 2 dx 100<\/span>/.test(ps.html || ""),
     "a page listening for pointer events says so; a drag reaches it as pointerdown, two pointermoves and pointerup (dx 100 CSS px), and it takes the gesture");
  // ---- the clipboard, both ways
  G.__h3_load(JSON.stringify({ url: "/c", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><input id="f" value="from the field"><button id="c">copy</button><span id="co">-</span><script>
    document.getElementById('c').addEventListener('click', function () { navigator.clipboard.writeText('HOM3 copied').then(function () { document.getElementById('co').textContent = 'copied'; }); });
    </script></body></html>` }));
  gs = JSON.parse(G.__h3_state());
  G.__h3_click(jof(gs.html, "c")); await tick(); await tick();
  let cs = JSON.parse(G.__h3_state());
  ok(cs.clip === "HOM3 copied" && /<span id="co"[^>]*>copied<\/span>/.test(cs.html || ""), "navigator.clipboard.writeText hands its text to the engine's clipboard and resolves");
  G.document.getElementById("f").select(); G.document.execCommand("copy");
  cs = JSON.parse(G.__h3_state());
  ok(cs.clip === "from the field", "select() and execCommand('copy') copy a field's text");
  // ---- a promise nobody caught: the page hears it; if it does not take it, the log names it
  G.__h3_load(JSON.stringify({ url: "/u", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><span id="u">-</span><script>
    window.addEventListener('unhandledrejection', function (e) { document.getElementById('u').textContent = 'heard ' + e.reason.message; e.preventDefault(); });
    </script></body></html>` }));
  G.__h3_state(); G.__h3_unhandled(new Error("boom"), null);
  let us = JSON.parse(G.__h3_state());
  G.__h3_load(JSON.stringify({ url: "/u2", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><span id="u">-</span></body></html>` }));
  G.__h3_state(); G.__h3_unhandled(new Error("bust"), null);
  const us2 = JSON.parse(G.__h3_state());
  ok(/heard boom/.test(us.html || "") && !us.log.some(l => /nobody caught/.test(l)) && us2.log.some(l => /nobody caught.*bust/.test(l)),
     "unhandledrejection reaches a page that listens (and the log stays quiet when it takes it); otherwise the log names the error");
  // ---- a table built by its own methods (insertRow, insertCell), read back by rows and cells
  // (what Chromium does with the same script: the rows go with the last row, into the head; an
  // empty table gets a tbody)
  G.__h3_load(JSON.stringify({ url: "/tb", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><table id="t"><thead><tr><th>a</th><th>b</th></tr></thead></table><table id="u"></table><span id="o">-</span><script>
    var t = document.getElementById('t'), r = t.insertRow(), c1 = r.insertCell(), c2 = r.insertCell(0);
    c1.textContent = 'one'; c2.textContent = 'zero';
    var r2 = t.insertRow(-1); r2.insertCell().textContent = 'two'; t.rows[1].cells[1].colSpan = 2;
    t.createCaption().textContent = 'cap';
    var u = document.getElementById('u'); u.insertRow().insertCell().textContent = 'u1'; u.insertRow(0).insertCell().textContent = 'u0';
    document.getElementById('o').textContent = [t.rows.length, t.tBodies.length, t.tHead ? 'head' : '-', r.rowIndex, r2.sectionRowIndex, c1.cellIndex, c1.colSpan, t.rows[1].cells[0].textContent, t.caption.textContent].join(',');
    </script></body></html>` }));
  const tbs = JSON.parse(G.__h3_state()), tbh = (tbs.html || "").replace(/ data-j="\d+"/g, "");
  ok(/<span id="o"[^>]*>3,0,head,1,2,1,2,zero,cap<\/span>/.test(tbh)
     && tbh.indexOf('<table id="t"><caption>cap</caption><thead><tr><th>a</th><th>b</th></tr><tr><td>zero</td><td colspan="2">one</td></tr><tr><td>two</td></tr></thead></table>') >= 0
     && tbh.indexOf('<table id="u"><tbody><tr><td>u0</td></tr><tr><td>u1</td></tr></tbody></table>') >= 0,
     "a table built by insertRow and insertCell as Chromium builds it, read back by rows, tBodies, tHead, cells, rowIndex, cellIndex and colSpan");
  // ---- a canvas a page draws on in 3D (WebGL): its calls recorded as lines for the engine
  G.__h3_load(JSON.stringify({ url: "/sky", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><canvas id="g" width="64" height="48"></canvas><canvas id="h"></canvas><span id="o">-</span><script>
    var c = document.getElementById('g'), gl = c.getContext('webgl2', { alpha: false, antialias: false });
    var again = c.getContext('webgl2'), other = c.getContext('2d'), one = document.getElementById('h').getContext('webgl');
    function sh(t, src) { var s = gl.createShader(t); gl.shaderSource(s, src); gl.compileShader(s); return s; }
    var p = gl.createProgram();
    gl.attachShader(p, sh(gl.VERTEX_SHADER, '#version 300 es\\nlayout(location=0) in vec2 aP; void main(){ gl_Position=vec4(aP,0.0,1.0); }'));
    gl.attachShader(p, sh(gl.FRAGMENT_SHADER, '#version 300 es\\nprecision highp float; struct L { vec3 at; float k; }; uniform L uL[2]; uniform float uT; uniform mat2 uM; out vec4 o; void main(){ o=vec4(uL[1].at*uT*uM[0][0], uL[0].k); }'));
    gl.linkProgram(p); gl.useProgram(p);
    var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    gl.uniform1f(gl.getUniformLocation(p, 'uT'), 0.5); gl.uniform3fv(gl.getUniformLocation(p, 'uL[1].at'), [1, 2, 3]); gl.uniformMatrix2fv(gl.getUniformLocation(p, 'uM'), false, [1, 0, 0, 1]);
    var t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texImage2D(gl.TEXTURE_2D, 0, gl.R32F, 2, 1, 0, gl.RED, gl.FLOAT, new Float32Array([1.5, -2]));
    gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3); gl.drawArraysInstanced(gl.TRIANGLES, 0, 3, 4);
    c.width = 128;
    document.getElementById('o').textContent = [!!gl, again === gl, other === null, !!one, gl.drawingBufferWidth, gl.getParameter(gl.VERSION).indexOf('WebGL 2.0') >= 0,
      gl.getShaderParameter(sh(gl.VERTEX_SHADER, 'x'), gl.COMPILE_STATUS), gl.getProgramParameter(p, gl.LINK_STATUS), gl.getUniformLocation(p, 'nope') === null,
      !!gl.getExtension('OES_texture_float_linear'), gl.getExtension('EXT_color_buffer_float') === null, !!one.getExtension('OES_texture_float'), gl.TRIANGLES, gl.getError()].join(',');
    </script></body></html>` }));
  const gst = JSON.parse(G.__h3_state()), gcv = (gst.cv || []).filter(c => c.g)[0] || {}, gln = (gcv.c || "").split("\n");
  ok(/<span id="o"[^>]*>true,true,true,true,128,true,true,true,true,true,true,true,4,0<\/span>/.test(gst.html || ""),
     "a canvas gives one WebGL context (the same one when asked again, no 2D one beside it); it answers what a page asks before drawing: version, shader and link status, locations, extensions");
  ok(gcv.g === 1 && /^ctx 64 48 0 /.test(gln[0] || "") && gln.some(l => /^ss \d+ v /.test(l)) && gln.some(l => /^ss \d+ f /.test(l)) && gln.some(l => /^lp \d+ \d+ \d+ 1 aP 0$/.test(l)) && gln.some(l => /^ul \d+ \d+ uL%5B1%5D\.at$/.test(l)) && gln.some(l => /^u \d+ f 3 1 2 3$/.test(l))
     && gln.some(l => /^bd \d+ 34962 35044 000080bf000080bf00004040000080bf000080bf00004040$/.test(l)) && gln.includes("da 4 0 3 1") && gln.includes("da 4 0 3 4") && gln.some(l => /^ti 3553 0 33326 2 1 6403 5126 0000c03f000000c0$/.test(l))
     && gln.includes("sz 128 48") && gln[gln.length - 1] === "pr",
     "its calls reach the engine as lines: the context and its size, shader texts, the linked program with its uniforms by name, buffers and textures as their bytes, draws (instanced ones too), the end of the frame");
  // ---- a 2D canvas filled with a gradient: its line or circles and its stops reach the engine
  G.__h3_load(JSON.stringify({ url: "/glow", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><canvas id="cv" width="200" height="100"></canvas><script>
    var x = document.getElementById('cv').getContext('2d');
    x.translate(100, 10); x.scale(2, 2);
    var l = x.createLinearGradient(5, 0, 25, 0); l.addColorStop(1, 'rgba(0,0,255,0.5)'); l.addColorStop(0, '#f00');
    x.fillStyle = l; x.fillRect(5, 0, 20, 10);
    var r = x.createRadialGradient(10, 20, 2, 12, 20, 8); r.addColorStop(0, 'white'); r.addColorStop(0.5, '#ffcc0080'); r.addColorStop(1, 'transparent');
    x.fillStyle = r; x.globalAlpha = 0.5; x.beginPath(); x.rect(0, 12, 20, 16); x.fill();
    var one = x.createLinearGradient(0, 0, 1, 0); one.addColorStop(0.5, '#00ff00');
    x.fillStyle = one; x.globalAlpha = 1; x.setTransform(1, 0, 0, 1, 0, 0); x.fillRect(0, 0, 10, 10);
    </script></body></html>` }));
  const qst = JSON.parse(G.__h3_state()), qln = ((((qst.cv || [])[0]) || {}).c || "").split("\n");
  ok(qln[0] === "Q L 110 10 0 150 10 0 2 0 ff0000ff 1 0000ff80 1 4 110 10 150 10 150 30 110 30"
     && qln[1] === "Q R 120 50 4 124 50 16 3 0 ffffff80 0.5 ffcc0040 1 00000000 1 4 100 34 140 34 140 66 100 66"
     && qln[2] === "R 0 0 10 10 00ff00ff",
     "a 2D canvas's gradient fill reaches the engine as it is: along a line or between two circles, carried through the transform, its stops in order with the global alpha; a gradient with one stop is that colour");
  // ---- the pad: for a page that listens for keys the pad has, not for one that only hears Escape
  const padOf = (listen) => {
    G.__h3_load(JSON.stringify({ url: "/pad", now: 0, vw: 615, vh: 985, scripts: {}, html: `<html><body><canvas id="cv" width="64" height="64"></canvas><script>
      var x = document.getElementById('cv').getContext('2d'); x.fillRect(0, 0, 8, 8);
      ${listen}
      </script></body></html>` }));
    const s = JSON.parse(G.__h3_state()); return ((s.cv || [])[0] || {}).k;
  };
  ok(!padOf("document.addEventListener('keydown', function (e) { if (e.key === 'Escape') window.closed = 1; }); document.addEventListener('keydown', function () { window.busy = 1; });")
     && padOf("window.addEventListener('keydown', function (e) { if (e.key === 'ArrowLeft') window.left = 1; });") === 1
     && padOf("var keys = {}; window.addEventListener('keydown', function (e) { keys[e.key] = true; });") === 1
     && padOf("document.addEventListener('keyup', function (e) { if (e.keyCode === 32) window.jump = 1; });") === 1
     && !padOf("document.body.addEventListener('keydown', function (e) { if (e.key == 'Tab' || e.code === 'KeyQ') window.q = 1; });"),
     "the frame's pad is for a page that listens for keys the pad has (arrows, Space, Enter) or for any key; a listener that only hears Escape, or takes no event, does not ask for it");
  // a canvas with its own touch controls (the Arcade's falling-blocks game draws its pads on the
  // canvas and takes pointerdown; LastLight walks where it is tapped; the card games are tapped):
  // the engine's pad would cover them
  ok(!padOf("window.addEventListener('keydown', function (e) { if (e.key === 'ArrowLeft') window.left = 1; }); document.getElementById('cv').addEventListener('pointerdown', function () { window.pd = 1; });")
     && !padOf("window.addEventListener('keydown', function (e) { if (e.key === ' ') window.sp = 1; }); document.getElementById('cv').addEventListener('click', function () { window.c = 1; });")
     && padOf("window.addEventListener('keydown', function (e) { if (e.key === 'ArrowLeft') window.left = 1; }); document.getElementById('cv').addEventListener('mousemove', function () { window.mv = 1; });") === 1,
     "no pad over a canvas that takes taps itself (pointerdown, mousedown, touchstart, click); one that only follows the pointer (a paddle) keeps it");
  } catch (e) { fails++; say("FAIL the run stopped: " + (e && e.stack || e)); }
  say(fails ? "DOMTEST FAIL (" + fails + " of " + n + " checks)" : "DOMTEST PASS (" + n + " checks)");
  process.exitCode = fails ? 1 : 0;
})();
