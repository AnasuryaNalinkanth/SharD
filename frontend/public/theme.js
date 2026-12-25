// Runs before the page draws. A file of its own, because the page's security
// policy allows no scripts written into the HTML.
try {
  // the look chosen in SharD's Settings; otherwise follow the system
  var t = localStorage.getItem('shard-theme')
  if (/^(light|dark|classic|luna|aero|minimal|apple|mono|discord)$/.test(t)) document.documentElement.dataset.theme = t
} catch (e) {}
