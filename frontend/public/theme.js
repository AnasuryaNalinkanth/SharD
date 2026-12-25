// Runs before the page draws. A file of its own, because the page's security
// policy allows no scripts written into the HTML.
// The look chosen in SharD's Settings (same rule as savedTheme in Appearance.tsx).
var t = 'mono'
try {
  var saved = localStorage.getItem('shard-theme')
  if (saved === 'light') t = 'whitespace'
  else if (/^(mono|whitespace|classic|luna|aero|minimal|apple|discord)$/.test(saved)) t = saved
} catch (e) {}
document.documentElement.dataset.theme = t
