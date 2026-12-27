import { expect, test as base, type Page } from '@playwright/test';

export const PIN = '2468';

/// Every test ends with a clean console; one that provokes a message says so.
export const test = base.extend<{ allowed: RegExp[] }>({
  allowed: [
    async ({ page }, use) => {
      const allowed: RegExp[] = [];
      const said: string[] = [];
      page.on('pageerror', (error) => said.push(String(error)));
      page.on('console', (message) => {
        if (['error', 'warning'].includes(message.type())) said.push(message.text());
      });
      await use(allowed);
      expect(said.filter((text) => !allowed.some((one) => one.test(text)))).toEqual([]);
    },
    { auto: true },
  ],
});

/// With a finger, as on the page of fohmixer: the last digit is the end of it.
export async function type(page: Page, pin: string) {
  const keys = page.getByRole('group', { name: 'Keypad' });
  for (const digit of pin) await keys.getByRole('button', { name: digit, exact: true }).click();
}

export async function enter(page: Page) {
  await page.goto('/');
  await type(page, PIN);
  // The device and its plug-ins take a moment to start.
  await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/);
  // Only once the sources come in is it known how long the network takes, which
  // is part of the times that the page tells.
  const missing = async () => {
    const status = await (await page.request.get('/api/status')).json();
    return status.problems.filter((one: string) => /(comes from|waits for) the network|engine/.test(one));
  };
  await expect.poll(missing).toEqual([]);
}
