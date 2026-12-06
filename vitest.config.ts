import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// Dedicated Vitest config:
// - Skips @tailwindcss/vite full-repo CSS scanning during unit tests
// - Uses worker_threads (faster than Windows child process forks while preserving full isolation)
// - Enables Vitest's persistent filesystem module transform cache across runs
export default defineConfig({
  plugins: [react()],
  test: {
    pool: "threads",
    fsModuleCache: true,
  },
});
