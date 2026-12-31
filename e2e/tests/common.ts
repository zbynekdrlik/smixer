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
  // is part of the times that the page tells; and a strip that goes by another
  // computer is silent until that has answered.
  const missing = async () => {
    const status = await (await page.request.get('/api/status')).json();
    return status.problems.filter((one: string) => /(comes from|waits for) the network|engine|nobody knows/.test(one));
  };
  await expect.poll(missing).toEqual([]);
}

export type Point = readonly [number, number];

/// Fingers on the glass as the browser itself takes them: it decides whether they scroll the
/// page or go to what is under them. A mouse goes past all of that.
export async function glass(page: Page) {
  const browser = await page.context().newCDPSession(page);
  const send = (type: 'touchStart' | 'touchMove' | 'touchEnd', points: Point[]) =>
    browser.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
  return {
    /// All fingers go down at `from`, by `by` in twelve steps, rest there, and go up again. One
    /// that goes up while it moves throws, and the browser makes no click of a tap in the 0.15 s
    /// after that, which no hand is quick enough for.
    async drag(from: Point[], by: Point) {
      await send('touchStart', from);
      for (let step = 1; step <= 12; step++) {
        await send('touchMove', from.map(([x, y]) => [x + (by[0] * step) / 12, y + (by[1] * step) / 12] as const));
      }
      await page.waitForTimeout(100);
      await send('touchEnd', []);
    },
  };
}
