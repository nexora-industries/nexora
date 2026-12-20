import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwind from '@tailwindcss/vite'
const api = process.env.NEXORA_API_URL ?? "http://127.0.0.1:3000"
const port = Number(process.env.NEXORA_WEB_PORT ?? 5173)
export default defineConfig({
 plugins:[react(),tailwind()],
 server:{port,strictPort:true,proxy:{'/api':api,'/mcp':api}},
})
