import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import './themes.css'
import App from './App.tsx'
import { AskHost } from './components/Ask.tsx'
import { AuthGate } from './components/SignIn.tsx'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <AuthGate>{(user, signOut) => <App key={user.id} user={user} onSignOut={signOut} />}</AuthGate>
    <AskHost />
  </StrictMode>,
)
