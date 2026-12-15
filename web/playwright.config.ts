import {defineConfig} from "@playwright/test"
export default defineConfig({
 testDir:"./e2e",
 workers:1,
 use:{baseURL:process.env.NEXORA_E2E_BASE_URL??"http://127.0.0.1:5173"},
 expect:{timeout:8500},
})
