import { readFileSync } from 'node:fs';
import { expect, test as base, type Page } from '@playwright/test';

const PIN = '2468';

/// Every test ends with a clean console; one that provokes a message says so.
const test = base.extend<{ allowed: RegExp[] }>({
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

async function enter(page: Page) {
  await page.goto('/');
  await page.getByLabel('PIN').fill(PIN);
  await page.getByRole('button', { name: 'ENTER' }).click();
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

const row = (page: Page, name: string) =>
  page.locator('.row').filter({ has: page.getByText(name, { exact: true }) });

/// Milliseconds as the panel says them.
async function told(page: Page) {
  return Number.parseFloat(await page.getByTestId('wait').innerText());
}

test('only the PIN opens the page, and it stays open @phone', async ({ page, allowed }) => {
  await page.goto('/');
  allowed.push(/401 \(Unauthorized\)/);
  await page.getByLabel('PIN').fill('1111');
  await page.getByRole('button', { name: 'ENTER' }).click();
  await expect(page.getByRole('status')).toHaveText('That is not the PIN.');
  await enter(page);
  const version = /^version = "(.*)"/m.exec(readFileSync('../Cargo.toml', 'utf8'))?.[1];
  await expect(page.getByTestId('version')).toHaveText(`v${version}`);
  await page.reload();
  await expect(page.locator('.row')).toHaveCount(7);
  // Nothing is wider than the screen.
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  expect(wide).toBeLessThanOrEqual(0);
  // What was picked is on the screen, also where the panel is below the list.
  await row(page, 'HAND 1').click();
  await expect(page.getByRole('heading', { name: 'HAND 1' })).toBeInViewport();
  await page.getByTestId('state').click();
  await page.getByRole('button', { name: 'LOG OUT' }).click();
  await expect(page.getByLabel('PIN')).toBeVisible();
});

test('a later source waits less, and that outlives a reload', async ({ page }) => {
  await enter(page);
  await row(page, 'BAND 2').click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  await expect(late).toHaveValue('235.0');
  const before = await told(page);
  await page.getByRole('button', { name: 'Arrives late by: more' }).click();
  await expect(late).toHaveValue('236.0');
  await expect.poll(() => told(page)).toBeCloseTo(before - 1, 1);
  await late.fill('135,5');
  await late.press('Enter');
  await expect(late).toHaveValue('135.5');
  await expect.poll(() => told(page)).toBeCloseTo(before + 99.5, 1);
  await expect(row(page, 'BAND 2').locator('.late')).toHaveText('136');
  // What is no number changes nothing.
  await late.fill('soon');
  await late.press('Enter');
  await expect(late).toHaveValue('135.5');
  await page.reload();
  await row(page, 'BAND 2').click();
  await expect(late).toHaveValue('135.5');
  await late.fill('235');
  await late.press('Enter');
  await expect.poll(() => told(page)).toBeCloseTo(before, 1);
});

test('what cannot be is refused with its reason', async ({ page }) => {
  await enter(page);
  await row(page, 'CG').click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  await expect(late).toHaveValue('60.0');
  await late.fill('600');
  await late.press('Enter');
  const why = page.getByRole('alert');
  await expect(why).toContainText('ms');
  await expect(late).toHaveValue('60.0');
  await why.click();
  await expect(why).toBeHidden();
});

test('a strip is moved, muted and heard from another source', async ({ page }) => {
  await enter(page);
  const moderator = row(page, 'MODERATOR');
  await moderator.click();
  await expect(moderator).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: /^wi-fi/ }).click();
  await expect(moderator.locator('.src')).toHaveText('wi-fi');
  await expect(moderator.locator('.late')).toHaveText('199');

  const fader = page.getByLabel('Fader');
  await expect(moderator.locator('.lu')).toHaveText(/^-\d+\.\d$/);
  await fader.focus();
  await fader.press('End');
  await expect(fader).toHaveAttribute('aria-valuetext', '+6.0 dB');
  await fader.press('ArrowLeft');
  await fader.press('ArrowLeft');
  await expect(fader).toHaveAttribute('aria-valuetext', '+5.8 dB');
  await fader.press('Home');
  await expect(fader).toHaveAttribute('aria-valuetext', 'off');

  const mute = page.getByRole('button', { name: 'MUTE' });
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'true');
  await expect(moderator).toHaveClass(/muted/);
  // Another browser sees the same.
  const other = await page.context().newPage();
  await other.goto('/');
  await expect(row(other, 'MODERATOR')).toHaveClass(/muted/);
  await other.close();
  await mute.click();
  await expect(moderator).not.toHaveClass(/muted/);
});

test('plug-ins are taken out and put back, and their time stays', async ({ page }) => {
  await enter(page);
  await page.getByRole('button', { name: 'HAND MICS' }).click();
  const chain = page.getByTestId('chain');
  await expect(chain).toContainText('heard, 142.7 ms');
  await chain.getByRole('button', { name: 'IN', exact: true }).click();
  await expect(chain).toContainText('taken out, 142.7 ms');
  await page.getByTestId('state').click();
  await expect(page.getByTestId('problems')).toContainText('switched off');
  await page.getByRole('button', { name: 'HAND MICS' }).click();
  await chain.getByRole('button', { name: 'OUT', exact: true }).click();
  await expect(chain).toContainText('heard, 142.7 ms');
  // The test plug-in has no window. That is said, and can be put away.
  await chain.getByRole('button', { name: /^Open the window/ }).first().click();
  const why = page.getByRole('alert');
  await expect(why).toBeVisible();
  await why.click();
  await expect(why).toBeHidden();
});

test('switching off wants a second press, and on again is on', async ({ page }) => {
  await enter(page);
  await page.getByTestId('state').click();
  await page.getByRole('button', { name: 'SWITCH OFF' }).click();
  await expect(page.getByTestId('state')).not.toHaveText('SWITCHED OFF');
  await page.getByRole('button', { name: /SURE\?/ }).click();
  await expect(page.getByTestId('state')).toHaveText('SWITCHED OFF');
  // Nothing sounds, so nothing is lit: not the last levels, and not a page
  // that comes only now.
  const lit = () =>
    page.locator('.meter > span').evaluateAll((all) => all.map((one) => (one as HTMLElement).style.transform));
  const dark = async () => {
    await expect.poll(async () => (await lit()).filter((one) => one !== 'scaleX(0)')).toEqual([]);
    await expect(page.getByTestId('integrated')).not.toHaveText(/\d/);
  };
  await dark();
  await page.reload();
  await expect(page.getByTestId('state')).toHaveText('SWITCHED OFF');
  await dark();
  await page.getByRole('button', { name: 'SWITCH ON' }).click();
  await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/, {
    timeout: 30_000,
  });
  await expect(page.getByTestId('integrated')).toHaveText(/^-\d+\.\d$/);
});

test('a server that says nothing any more is missed, and found again', async ({ page }) => {
  let frozen = false;
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      if (!frozen) socket.send(message);
    });
  });
  await enter(page);
  const gone = page.getByRole('alert').filter({ hasText: 'does not answer' });
  await expect(gone).toBeHidden();
  // As when the computer hangs: the connection stays, and nothing comes.
  frozen = true;
  await expect(gone).toBeVisible();
  await expect(page.getByTestId('state')).toHaveText('ENGINE DOES NOT RUN');
  frozen = false;
  await expect(gone).toBeHidden();
  await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/);
});
