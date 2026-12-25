import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import './themes.css'
import './android.ts'
import App from './App.tsx'
import { AskHost } from './components/Ask.tsx'
import { AuthGate } from './components/SignIn.tsx'

// The browser's own right-click menu (Back, Reload, Print) has no place in an app
// window. It stays where it is useful: in text fields and on selected text.
window.addEventListener('contextmenu', (e) => {
  const t = e.target as Element
  if (!t.closest?.('input, textarea') && !window.getSelection()?.toString()) e.preventDefault()
})

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <AuthGate>{(user, signOut) => <App key={user.id} user={user} onSignOut={signOut} />}</AuthGate>
    <AskHost />
  </StrictMode>,
)
