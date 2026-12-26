/* A loader as the app's overlay has: it defines where its parts register, then adds them as
 * scripts of their own (deferred). A part that runs without it says so where the page can see. */
(function () {
  "use strict";
  var have = [];
  var T = window.H3T = window.H3T || {};
  var orphan = false;
  try { orphan = sessionStorage.getItem("h3t.orphan") === "1"; } catch (e) {}
  function show() { document.getElementById("parts").textContent = "parts: " + (have.length ? have.join(", ") : "none") + (orphan ? " (a part ran without its loader)" : ""); }
  T.reg = function (id) { have.push(id); show(); };
  var s = document.createElement("script");
  s.src = "/static/js/back_part.js";
  s.defer = true;
  document.head.appendChild(s);
  show();
})();
