import { defineConfig, devices } from '@playwright/test';

// The rehearsal is the whole of smixer on this computer alone
// (crates/sx-mixer/examples/rehearsal.rs). It is one mixer, so one test at a
// time.
const PORT = Number(process.env.E2E_PORT ?? 18490);

export default defineConfig({
  testDir: 'tests',
  workers: 1,
  fullyParallel: false,
  forbidOnly: true,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  use: { baseURL: `http://127.0.0.1:${PORT}`, trace: 'retain-on-failure' },
  projects: [
    { name: 'desktop', use: { ...devices['Desktop Chrome'], viewport: { width: 1500, height: 1000 } } },
    { name: 'phone', use: { ...devices['Pixel 7'] }, grep: /@phone/ },
  ],
  webServer: {
    command: `cargo run --locked -p sx-mixer --example rehearsal -- ${PORT} ${PORT + 1}`,
    url: `http://127.0.0.1:${PORT}/`,
    timeout: 120_000,
    gracefulShutdown: { signal: 'SIGTERM', timeout: 5_000 },
  },
});
