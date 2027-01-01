import { defineConfig, devices } from '@playwright/test';

// The rehearsal is the whole of smixer on this computer alone
// (crates/sx-mixer/examples/rehearsal.rs). It is one mixer, so one test at a
// time.
const PORT = Number(process.env.E2E_PORT ?? 18490);
// The programs beside it are the server's and the engine's. All are built at
// once and as in CI: `cargo run` would build most of it again, because one
// package alone needs less of its dependencies.
const BUILD = 'cargo build --locked -p sx-mixer -p sx-server --bins --example rehearsal';
const TARGET = process.env.CARGO_TARGET_DIR ?? '../target';
const WINDOWS = process.platform === 'win32';
// The plug-ins for Windows, on Linux under Wine (the example says how).
const WINE = !!process.env.SMIXER_TEST_WINE;
// Without the shell in between, it is this program that is told to end.
const RUN = WINDOWS
  ? `${TARGET}/debug/examples/rehearsal.exe`.replaceAll('/', '\\')
  : `exec ${TARGET}/debug/examples/rehearsal`;

// Only the plug-ins for Windows have windows.
const tests = (which: string) => new RegExp(`^${WINDOWS || WINE ? '(?=.*@windows)' : '(?!.*@windows)'}${which}`);

export default defineConfig({
  testDir: 'tests',
  workers: 1,
  fullyParallel: false,
  forbidOnly: true,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  use: { baseURL: `http://127.0.0.1:${PORT}`, trace: 'retain-on-failure' },
  projects: [
    {
      name: 'desktop',
      use: { ...devices['Desktop Chrome'], viewport: { width: 1500, height: 1000 } },
      grep: tests('(?!.*@finger)'),
    },
    { name: 'phone', use: { ...devices['Pixel 7'] }, grep: tests('.*(@phone|@finger)') },
    { name: 'tablet', use: { ...devices['Galaxy Tab S9 landscape'] }, grep: tests('.*@finger') },
  ],
  webServer: {
    // Two are for fohmixer: with them it knows its tracks. Then the hall's, and
    // that of another computer that a strip goes by.
    command: `${BUILD} && ${RUN} ${[0, 1, 2, 3, 4, 5].map((nth) => PORT + nth).join(' ')}`,
    // What cargo runs has it from .cargo/config.toml: no Dante device of a test
    // shows up in the network.
    env: { DSTACK_TEST_LOOPBACK: '1', ASTACK_TESTPLUG_WINDOW: '1' },
    url: `http://127.0.0.1:${PORT}/`,
    timeout: 120_000,
    gracefulShutdown: { signal: 'SIGTERM', timeout: 10_000 },
  },
});
