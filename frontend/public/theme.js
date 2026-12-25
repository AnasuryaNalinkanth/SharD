// The look chosen in SharD's Settings, before the first paint (same rule as savedTheme in
// Appearance.tsx). A file of its own because the content security policy allows no inline scripts.
var t = 'mono'
try {
  var saved = localStorage.getItem('shard-theme')
  if (saved === 'light') t = 'whitespace'
  else if (/^(mono|whitespace|classic|luna|aero|minimal|apple|discord)$/.test(saved)) t = saved
} catch (e) {}
document.documentElement.dataset.theme = t
