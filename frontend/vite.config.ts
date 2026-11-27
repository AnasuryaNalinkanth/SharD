import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// Dev: run the backend with `python shard_desktop.py --browser` and set
// SHARD_API to its address to proxy /api calls while using `npm run dev`.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    proxy: process.env.SHARD_API ? { '/api': process.env.SHARD_API } : undefined,
  },
})
