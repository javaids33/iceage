/* Runs before first paint (loaded without defer) so a saved theme never flashes. Light is the default. */
(function () {
  var theme = "light";
  try { if (window.localStorage.getItem("iceage-theme") === "dark") theme = "dark"; } catch (e) { /* storage blocked: stay light */ }
  document.documentElement.setAttribute("data-theme", theme);
})();
