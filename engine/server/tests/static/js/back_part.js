/* A part of the page: it registers with the loader. */
(function () {
  if (!window.H3T || typeof window.H3T.reg !== "function") {
    try { sessionStorage.setItem("h3t.orphan", "1"); } catch (e) {}
    return;
  }
  window.H3T.reg("part one");
})();
