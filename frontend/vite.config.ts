import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// Dev: run the app with `cargo run --release -- --browser` (in rust/) and set
// SHARD_API to its address to proxy /api calls while using `npm run dev`.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    proxy: process.env.SHARD_API ? { '/api': process.env.SHARD_API } : undefined,
  },
})
