import { expect, type Page } from '@playwright/test';
import { enter, glass, type Point, test } from './common';

const strip = (page: Page, name: string) =>
  page.getByTestId('strip').filter({ has: page.getByRole('button', { name: `Mute ${name}`, exact: true }) });
const fader = (page: Page, name: string) => page.getByLabel(`Fader ${name}`, { exact: true });
const mute = (page: Page, name: string) => page.getByRole('button', { name: `Mute ${name}`, exact: true });
const undo = (page: Page) => page.getByRole('button', { name: 'UNDO' });
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);

/// Takes a fader by its cap, which is at `from` of its way, to `to`; 0 is below.
async function pull(page: Page, name: string, from: number, to: number) {
  const way = fader(page, name);
  await way.scrollIntoViewIfNeeded();
  const box = (await way.boundingBox())!;
  const at = (part: number) => [box.x + box.width / 2, box.y + box.height * (1 - part)] as const;
  await page.mouse.move(...at(from));
  await page.mouse.down();
  await page.mouse.move(...at(to), { steps: 12 });
  await page.mouse.up();
}

/// Two taps, 50 to 250 ms apart, which bring a fader to 0 dB. Each event says itself
/// when it was: sent one after the other from a busy computer they come up to a second
/// apart and are no double tap, and what stays down makes the next test fail.
async function tap(page: Page, name: string) {
  const way = fader(page, name);
  const box = (await way.boundingBox())!;
  const browser = await page.context().newCDPSession(page);
  const now = Date.now() / 1000;
  const at = { x: box.x + box.width / 2, y: box.y + box.height / 2, button: 'left', clickCount: 1 } as const;
  await Promise.all(
    (['mousePressed', 'mouseReleased', 'mousePressed', 'mouseReleased'] as const).map((type, nth) =>
      browser.send('Input.dispatchMouseEvent', { ...at, type, timestamp: now + nth * 0.05 }),
    ),
  );
  await browser.detach();
  await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
}

/// Changes what the server says of itself and of the state on its way here.
async function hear(page: Page, change: (said: Record<string, any>) => void) {
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      const said = JSON.parse(String(message));
      change(said);
      socket.send(JSON.stringify(said));
    });
  });
}

test('the page begins with the desk that a service is run from @phone', async ({ page }) => {
  await enter(page);
  // The tracks of fohmixer's page in their order, in their groups.
  const names = page.getByTestId('strip').getByRole('button', { name: /^Mute / });
  await expect(names).toHaveText(['HAND 1', 'HAND 2', 'MODERATOR', 'HAND MICS', 'BAND', 'BAND 2', 'CG']);
  await expect(strip(page, 'HAND 1').getByTestId('loud')).toHaveText(/^\u2212\d+\.\dLUFS$/);
  await expect(page.getByTestId('stream')).toHaveText(/^\u2212\d+\.\d$/);
  // Its line grows from the right.
  const line = page.getByRole('img', { name: /poslednú minútu/ }).locator('path');
  await expect.poll(async () => (await line.getAttribute('d'))?.split('L').length ?? 0).toBeGreaterThan(4);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  // What is chosen shows its way, and leads into each step of it.
  const select = page.getByRole('button', { name: 'Select HAND 2' });
  await select.click();
  const sheet = page.getByRole('region', { name: 'The way of HAND 2' });
  await expect(sheet).toBeInViewport();
  await expect(sheet.getByRole('button', { name: /^SYNC/ })).toContainText(/čaká \d+ ms/);
  await expect(sheet.getByRole('button', { name: /TESTPLUG/ })).toContainText('spolu za HAND MICS');
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await sheet.getByRole('button', { name: 'Listen to HAND 2' }).click();
  await expect(page.getByTitle('Back to the stream')).toContainText('HAND 2');
  await page.getByRole('button', { name: 'Listen to the stream' }).click();
  await expect(page.getByTitle('Back to the stream')).toContainText('the stream');
  await sheet.getByRole('button', { name: /^EQ/ }).click();
  await expect(page.getByLabel('1 bell, gain').first()).toBeVisible();
  await page.getByRole('button', { name: 'BACK TO MIX' }).click();
  await expect(select).toBeVisible();
  await page.getByRole('button', { name: 'Mastering of HAND MICS' }).click();
  await expect(page.getByRole('button', { name: 'BACK TO MIX' })).toBeHidden();
  await expect(page.getByRole('heading', { name: 'HAND MICS' }).first()).toBeVisible();
});

test('a fader moves the sound, and is taken back as a whole @phone', async ({ page }) => {
  await enter(page);
  const way = fader(page, 'HAND 1');
  await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
  const level = async () => {
    const bar = strip(page, 'HAND 1').locator('.ws-level');
    return Number.parseFloat(await bar.evaluate((one: HTMLElement) => one.style.getPropertyValue('--ws-l')));
  };
  await expect.poll(level).toBeGreaterThan(30);
  await pull(page, 'HAND 1', 0.85, 0.3);
  await expect(way).toHaveAttribute('aria-valuetext', /^-[1-4]\d\.\d dB$/);
  await expect.poll(level).toBeLessThan(25);
  // Another browser sees the same.
  const other = await page.context().newPage();
  await other.goto('/');
  const there = await way.getAttribute('aria-valuetext');
  await expect(fader(other, 'HAND 1')).toHaveAttribute('aria-valuetext', there!);
  await other.close();
  await undo(page).click();
  await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
  await expect(undo(page)).toBeDisabled();
  // Closed it lets nothing through.
  await pull(page, 'HAND 1', 0.85, -0.1);
  await expect(strip(page, 'HAND 1')).toContainText('\u2212\u221e');
  await expect.poll(level).toBe(0);
  await undo(page).click();
  await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
});

test('fingers move the faders they are on, and one that wipes across moves none @finger', async ({ page }) => {
  await enter(page);
  const names = ['HAND 1', 'HAND 2'];
  const [one, two] = names.map((name) => fader(page, name));
  await one.scrollIntoViewIfNeeded();
  const cap = async (name: string): Promise<Point> => {
    const box = (await fader(page, name).boundingBox())!;
    return [box.x + box.width / 2, box.y + box.height * 0.15];
  };
  const { height } = (await one.boundingBox())!;
  const fingers = await glass(page);
  // One finger, one fader, and the page stays where it is.
  const top = () => page.evaluate(() => [scrollY, document.querySelector('.desk')!.scrollLeft]);
  const before = await top();
  await fingers.drag([await cap('HAND 1')], [0, height * 0.4]);
  await expect(one).toHaveAttribute('aria-valuetext', /^-[1-4]?\d\.\d dB$/);
  await expect(two).toHaveAttribute('aria-valuetext', '0.0 dB');
  expect(await top()).toEqual(before);
  await undo(page).click();
  await expect(one).toHaveAttribute('aria-valuetext', '0.0 dB');
  // It keeps its place for a moment after a touch.
  await expect(one).not.toHaveClass(/ws-held/);
  // Two fingers, two faders.
  await fingers.drag([await cap('HAND 1'), await cap('HAND 2')], [0, height * 0.4]);
  for (const way of [one, two]) await expect(way).toHaveAttribute('aria-valuetext', /^-[1-4]?\d\.\d dB$/);
  // Each is one move, and UNDO takes back one after the other.
  await undo(page).click();
  await undo(page).click();
  for (const way of [one, two]) await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
  // A finger that wipes over the names wants to see the other strips: nothing is muted by it.
  const name = (await mute(page, 'HAND 2').boundingBox())!;
  await fingers.drag([[name.x + name.width - 4, name.y + name.height / 2]], [-name.width, 0]);
  for (const one of names) await expect(mute(page, one)).toHaveAttribute('aria-pressed', 'false');
  for (const way of [one, two]) await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
  // A tap on the name mutes, a second one opens.
  await mute(page, 'HAND 2').tap();
  await expect(mute(page, 'HAND 2')).toHaveAttribute('aria-pressed', 'true');
  await mute(page, 'HAND 2').tap();
  await expect(mute(page, 'HAND 2')).toHaveAttribute('aria-pressed', 'false');
});

test('a muted sound that is there calls, and one out of use is folded away @phone', async ({ page }) => {
  await enter(page);
  const band = strip(page, 'BAND');
  await mute(page, 'BAND').click();
  await expect(mute(page, 'BAND')).toHaveAttribute('aria-pressed', 'true');
  await expect(band).toContainText('MUTED');
  // Somebody plays into it, so its name is red.
  await expect(mute(page, 'BAND')).toHaveCSS('background-color', 'rgb(230, 57, 70)');
  // It stays under the finger, and is gone a little later.
  await pull(page, 'BAND', 0.85, -0.1);
  await expect(band).toContainText('\u2212\u221e');
  await expect(band).toBeVisible();
  await expect(band).toBeHidden();
  const group = page.getByRole('region', { name: 'BAND', exact: true });
  const more = group.getByRole('button', { name: '1 MORE' });
  await more.click();
  await expect(band).toBeVisible();
  await group.getByRole('button', { name: 'LESS' }).click();
  await expect(band).toBeHidden();
  await undo(page).click();
  await expect(band).toBeVisible();
  await expect(fader(page, 'BAND')).toHaveAttribute('aria-valuetext', '0.0 dB');
  await undo(page).click();
  await expect(mute(page, 'BAND')).toHaveAttribute('aria-pressed', 'false');
  await expect(band).not.toContainText('MUTED');
});

test('a strip that is kept silent says why, and is heard again by itself @phone', async ({ page, baseURL }) => {
  const other = new URL(baseURL!);
  other.port = String(Number(other.port) + 5);
  const say = (active: string) => page.request.get(new URL(`/say/${active}`, other).href);
  const heard = async () => (await (await page.request.get('/api/status')).json()).heard;
  await enter(page);
  const cg = strip(page, 'CG');
  const why = cg.getByTestId('why');
  try {
    await expect(cg.getByTestId('loud')).toBeVisible();
    await expect(cg).not.toContainText('SILENT');
    expect(await heard()).toContain('cg');

    await say('active');
    await expect(why).toHaveText('v jacku kamery je interkom');
    await expect(cg).toContainText('SILENT');
    // All of it can be read, and the fader stands beside the others as before.
    const fits = async () => expect(await why.evaluate((it) => it.scrollHeight - it.clientHeight)).toBe(0);
    await fits();
    const top = async (name: string) => (await fader(page, name).boundingBox())!.y;
    expect(await top('CG')).toBeCloseTo(await top('BAND 2'), 0);
    await expect.poll(heard).not.toContain('cg');
    // The mute is as it was, and says enough when it is on.
    await expect(mute(page, 'CG')).toHaveAttribute('aria-pressed', 'false');
    await mute(page, 'CG').click();
    await expect(cg).toContainText('MUTED');
    await expect(cg).not.toContainText('SILENT');
    await expect(why).toHaveCount(0);
    await mute(page, 'CG').click();
    await expect(why).toBeVisible();

    // It says so on its own page too.
    await cg.getByRole('button', { name: 'Input of CG' }).click();
    await expect(page.getByText('V streame ticho: v jacku kamery je interkom')).toBeVisible();
    await page.getByRole('button', { name: /BACK TO MIX/ }).click();
    const view = (name: string) => page.getByRole('button', { name, exact: true }).first();
    await view('MAP').click();
    const row = page.getByTestId('row').filter({ hasText: 'CG' });
    await expect(row.getByText('SILENT')).toHaveAttribute('title', 'V streame ticho: v jacku kamery je interkom');
    await view('MIX').click();

    // What is not clear is told as that.
    await say('unknown');
    await expect(why).toHaveText('nevie sa, či v jacku kamery je interkom');
    await fits();
    const problem = async () => (await (await page.request.get('/api/status')).json()).problems;
    await expect.poll(problem).toContainEqual(expect.stringContaining('CG is open and silent: nobody knows'));
  } finally {
    await say('inactive');
  }
  await expect(why).toHaveCount(0);
  await expect(cg.getByTestId('loud')).toBeVisible();
  await expect.poll(heard).toContain('cg');
});

test('a sound that comes too strong is mended from its strip', async ({ page }) => {
  await enter(page);
  const input = page.getByRole('button', { name: 'Input of HAND 2' });
  // Without a point it leads to where one is set.
  await expect(input).toHaveText('INPUT\u2013');
  await input.click();
  await page.getByRole('button', { name: 'THIS IS THE POINT' }).click();
  await expect(page.getByTestId('strength')).toContainText('na vyladenom bode');
  const gain = page.getByLabel('Input gain');
  await gain.focus();
  for (let nth = 0; nth < 60; nth++) await gain.press('ArrowUp');
  await expect(gain).toHaveAttribute('aria-valuetext', '6.0 dB');
  await page.waitForTimeout(1_600);
  await page.getByRole('button', { name: 'BACK TO MIX' }).click();
  await expect(input).toHaveText(/^INPUT\u2212[4-8]\.\d dB$/);
  // Muted it is nobody's voice, and a press changes nothing of it.
  await mute(page, 'HAND 2').click();
  await expect(input).not.toContainText('dB');
  await mute(page, 'HAND 2').click();
  await expect(input).toHaveText(/^INPUT\u2212[4-8]\.\d dB$/);
  await input.click();
  await expect(input).toHaveText('INPUTOK');
  for (let nth = 0; nth < 5; nth++) await undo(page).click();
  await expect(input).toHaveText('INPUT\u2013');
  await expect(undo(page)).toBeDisabled();
});

test('where the hall sets the strength, nothing takes it back and nobody is asked to', async ({ page }) => {
  await enter(page);
  const input = page.getByRole('button', { name: 'Input of MODERATOR' });
  const why = page.getByText('Silu tu nastavuje zvukár v sále');
  await expect(input).toHaveText('INPUTHALL');
  await input.click();
  await expect(why).toBeVisible();
  await expect(page.getByText('vráti sa na svoj bod')).toHaveCount(0);
  await expect(page.getByRole('button', { name: /^AUTO:/ })).toHaveCount(0);
  const strength = page.getByTestId('strength');
  await page.getByRole('button', { name: 'THIS IS THE POINT' }).click();
  await expect(strength).toContainText('na nastavenom bode');
  // By hand its gain can be set all the same.
  const gain = page.getByLabel('Input gain');
  await gain.focus();
  for (let nth = 0; nth < 60; nth++) await gain.press('ArrowUp');
  await expect(gain).toHaveAttribute('aria-valuetext', '6.0 dB');
  await expect(strength).toContainText('silnejšie než nastavený bod');
  await expect(page.getByRole('button', { name: /^Set the input of/ })).toHaveCount(0);
  await page.waitForTimeout(1_600);
  await page.getByRole('button', { name: 'BACK TO MIX' }).click();
  await expect(input).toHaveText('INPUTHALL');
  await expect(page.getByRole('button', { name: 'Input of HAND MICS' })).toHaveText('INPUTHALL');
  while (await undo(page).isEnabled()) await undo(page).click();
  // Where nobody mixes before us it is as it was.
  await page.getByRole('button', { name: 'Input of HAND 1' }).click();
  await expect(strength).toBeVisible();
  await expect(why).toHaveCount(0);
  await expect(page.getByText('vráti sa na svoj bod')).toBeVisible();
});

test('the stream is held to speech or to music @phone', async ({ page }) => {
  let loud = -19.4;
  await hear(page, (said) => {
    if (said.type === 'values') said.stream.sound.loud.short_term = loud;
  });
  await enter(page);
  const sum = page.getByRole('complementary', { name: 'Stream' });
  const number = page.getByTestId('stream');
  const GREEN = 'rgb(47, 199, 154)';
  await expect(sum).toContainText('v cieli');
  await expect(number).toHaveCSS('color', GREEN);
  await sum.getByRole('button', { name: /MUSIC/ }).click();
  await expect(sum).toContainText('o 5.4 pod cieľom');
  await expect(number).not.toHaveCSS('color', GREEN);
  loud = -13.2;
  await expect(sum).toContainText('v cieli');
  await expect(number).toHaveCSS('color', GREEN);
  // The map holds it to the same.
  await page.getByRole('button', { name: 'MAP', exact: true }).click();
  await expect(page.getByRole('complementary', { name: 'Stream' })).toContainText('cieľ \u221214');
});

test('the faders stay where they are when the engine is gone', async ({ page }) => {
  let gone = false;
  await hear(page, (said) => {
    if (said.type === 'server' && gone) said.engine = null;
  });
  await enter(page);
  await expect(fader(page, 'HAND 1')).toBeVisible();
  gone = true;
  await page.reload();
  await expect(page.getByTestId('state')).toHaveText('ENGINE DOES NOT RUN');
  await expect(fader(page, 'HAND 1')).toBeVisible();
});

test('a stream far from its aim is told, and the aim goes with the hall @phone', async ({ page }) => {
  let hall: object | null = null;
  await hear(page, (said) => {
    if (said.type === 'server') said.hall = hall;
  });
  await enter(page);
  const far = page.getByTestId('far');
  const aim = (name: string) => page.getByRole('group', { name: 'Aim' }).getByRole('button', { name });
  await expect(aim('SPEECH')).toHaveAttribute('aria-pressed', 'true');
  hall = { kind: 'music', off_db: null };
  await page.reload();
  await expect(aim('MUSIC')).toHaveAttribute('aria-pressed', 'true');
  await expect(far).toBeHidden();
  // Whoever knows better chooses the other one.
  await aim('SPEECH').click();
  await expect(aim('SPEECH')).toHaveAttribute('aria-pressed', 'true');
  hall = { kind: 'speech', off_db: 9 };
  await page.reload();
  await expect(far).toHaveText('Reč je v streame už dlhšie príliš tichá: pridaj asi 9 dB faderom skupiny, alebo tam, kadiaľ reč naozaj ide.');
  await expect(aim('SPEECH')).toHaveAttribute('aria-pressed', 'true');
  // The fader that it asks for is there, also in a group whose own is out of
  // the way otherwise.
  const all = strip(page, 'ALL ALREADY MASTERED');
  await expect(all).toBeVisible();
  expect(await wide(page)).toBeLessThanOrEqual(0);
  hall = { kind: 'speech', off_db: null };
  await page.reload();
  await expect(aim('SPEECH')).toHaveAttribute('aria-pressed', 'true');
  await expect(strip(page, 'HAND 1')).toBeVisible();
  await expect(far).toBeHidden();
  await expect(all).toBeHidden();
});

test('speech is held by itself, and that can be switched off and taken back @phone', async ({ page, baseURL }) => {
  test.setTimeout(180_000);
  const hub = new URL(baseURL!);
  hub.port = String(Number(hub.port) + 4);
  const say = (kind: string) => page.request.get(`${hub.origin}/say/${kind}`);
  await enter(page);
  const key = page.getByRole('button', { name: /^HOLD SPEECH/ });
  await expect(key).toHaveAttribute('aria-pressed', 'true');
  await expect(key).toContainText('SPEECH0.0 dB');
  expect(await wide(page)).toBeLessThanOrEqual(0);
  // Only the hands are heard, and too softly. The hall is no part of the desk.
  const others = async () => {
    await page.getByRole('button', { name: 'MAP', exact: true }).click();
    for (const other of ['BAND', 'BAND 2', 'CG', 'AMBIENCE 1']) await mute(page, other).last().click();
    await page.getByRole('button', { name: 'MIX', exact: true }).click();
  };
  await others();
  for (const hand of ['HAND 1', 'HAND 2', 'MODERATOR']) await pull(page, hand, 0.85, 0.6);
  const at = strip(page, 'HAND 1').locator('.db');
  const there = (await at.textContent())!;
  const held = async () => (await (await page.request.get('/api/status')).json()).hall.hold_db;
  try {
    // While nobody speaks nothing is done.
    await page.waitForTimeout(3_000);
    await expect(key).toContainText('SPEECH0.0 dB');
    await say('speech');
    const adds = async () => Number((await key.textContent())!.match(/([+\u2212]?[\d.]+) dB/)?.[1].replace('\u2212', '-'));
    await expect.poll(adds, { timeout: 40_000 }).toBeGreaterThan(3);
    expect(await held()).toBeGreaterThan(2.9);
    // The faders stay where whoever runs it has them.
    await expect(at).toHaveText(there);
    // It is told where the sound of the group goes too.
    await page.getByRole('button', { name: 'MAP', exact: true }).click();
    await expect(page.getByTestId('lead')).toHaveText(/^HOLD \+\d/);
    await page.getByRole('button', { name: 'MIX', exact: true }).click();
    // Switched off it goes away, and UNDO brings it back.
    await key.click();
    await expect(key).toContainText('OFF');
    await expect(key).toHaveAttribute('aria-pressed', 'false');
    await expect.poll(held, { timeout: 30_000 }).toBeLessThan(2.5);
    await undo(page).click();
    await expect(key).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(adds, { timeout: 40_000 }).toBeGreaterThan(3);
  } finally {
    await say('none');
    // Once it is off nothing of it stays for whoever comes next.
    if ((await key.getAttribute('aria-pressed')) === 'true') await key.click();
    await expect.poll(held, { timeout: 45_000 }).toBe(0);
    await key.click();
    await expect(key).toContainText('SPEECH0.0 dB');
    await others();
    for (const hand of ['HAND 1', 'HAND 2', 'MODERATOR']) await tap(page, hand);
  }
});

/// The mixer changes, as when somebody works on another page of it.
async function elsewhere(page: Page, work: (other: Page) => Promise<void>) {
  const other = await page.context().newPage();
  await other.goto('/');
  await work(other);
  await other.close();
}

test('the desk stays as it is while the server is gone for a moment', async ({ page }) => {
  let frozen = false;
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      if (!frozen) socket.send(message);
    });
  });
  await enter(page);
  const names = page.getByTestId('strip').getByRole('button', { name: /^Mute / });
  const before = await names.allTextContents();
  await page.getByRole('button', { name: 'Select HAND 2' }).click();
  const sheet = page.getByRole('region', { name: 'The way of HAND 2' });
  await expect(sheet).toBeVisible();
  frozen = true;
  await expect(page.getByRole('alert').filter({ hasText: 'does not answer' })).toBeVisible();
  await expect(names).toHaveText(before);
  await expect(sheet).toBeVisible();
  frozen = false;
  await expect(page.getByRole('alert')).toBeHidden();
  await expect(names).toHaveText(before);
  await expect(sheet).toBeVisible();
});

test('a group that is muted or lowered elsewhere shows its own fader', async ({ page }) => {
  await enter(page);
  // The one of the hand mics is there for good, as its fader is one of those a
  // service is run with.
  await expect(strip(page, 'HAND MICS')).toBeVisible();
  await expect(strip(page, 'ALL HAND MICS')).toHaveCount(0);
  const group = page.getByRole('region', { name: 'ALREADY MASTERED', exact: true });
  const all = strip(page, 'ALL ALREADY MASTERED');
  await expect(all).toBeHidden();
  await elsewhere(page, async (other) => {
    await other.getByRole('button', { name: 'MAP', exact: true }).click();
    await other.getByRole('button', { name: 'Mute ALREADY MASTERED', exact: true }).click();
    await expect(all).toBeVisible();
  });
  await expect(all).toContainText('MUTED');
  await expect(group).toHaveClass(/\bmut\b/);
  // It is mended right there, and is out of the way again a little later.
  await mute(page, 'ALL ALREADY MASTERED').click();
  await expect(all).not.toContainText('MUTED');
  await expect(group).not.toHaveClass(/\bmut\b/);
  await expect(all).toBeVisible();
  await expect(all).toBeHidden();
});

test('what somebody else changed since is not undone', async ({ page }) => {
  await enter(page);
  const way = fader(page, 'HAND 1');
  let there = '';
  await mute(page, 'HAND 2').click();
  await expect(mute(page, 'HAND 2')).toHaveAttribute('aria-pressed', 'true');
  await elsewhere(page, async (other) => {
    await mute(other, 'HAND 2').click();
    await expect(mute(page, 'HAND 2')).toHaveAttribute('aria-pressed', 'false');
    await mute(other, 'HAND 2').click();
    await expect(mute(page, 'HAND 2')).toHaveAttribute('aria-pressed', 'true');
    // The same as this page had set: it can be taken back.
    await undo(page).click();
    await expect(mute(page, 'HAND 2')).toHaveAttribute('aria-pressed', 'false');
    await pull(page, 'HAND 1', 0.85, 0.6);
    await pull(other, 'HAND 1', 0.6, 0.2);
    // Where the other page let go of it, not a value on the way there.
    await expect(async () => {
      there = (await fader(other, 'HAND 1').getAttribute('aria-valuetext'))!;
      expect(there).toMatch(/^-[2-5]\d\.\d dB$/);
      await expect(way).toHaveAttribute('aria-valuetext', there, { timeout: 1000 });
      await page.waitForTimeout(300);
      await expect(way).toHaveAttribute('aria-valuetext', there, { timeout: 100 });
    }).toPass();
  });
  await undo(page).click();
  await expect(page.getByRole('alert')).toContainText('medzitým');
  await expect(way).toHaveAttribute('aria-valuetext', there);
  await expect(undo(page)).toBeDisabled();
  await tap(page, 'HAND 1');
  await expect(way).toHaveAttribute('aria-valuetext', '0.0 dB');
});

test('what is pressed twice does nothing else the second time', async ({ page }) => {
  await enter(page);
  const select = page.getByRole('button', { name: 'Select HAND 2' });
  const box = (await select.boundingBox())!;
  const at = [box.x + box.width / 2, box.y + box.height / 2] as const;
  await page.mouse.click(...at);
  await page.mouse.click(...at);
  // Where it was is the way of the strip now, and none of it was pressed.
  const sheet = page.getByRole('region', { name: 'The way of HAND 2' });
  await expect(sheet).toBeVisible();
  await expect(page.getByTitle('Back to the stream')).toContainText('the stream');
  // Nor does the key of the view that is there begin it anew.
  const line = page.getByRole('img', { name: /poslednú minútu/ }).locator('path');
  const points = async () => (await line.getAttribute('d'))?.split('L').length ?? 0;
  await expect.poll(points).toBeGreaterThan(6);
  await page.getByRole('button', { name: 'MIX', exact: true }).click();
  await page.keyboard.press('Escape');
  expect(await points()).toBeGreaterThan(6);
  await expect(sheet).toBeVisible();
});

for (const [width, height] of [[820, 1180], [1024, 768], [1180, 820], [839, 412]]) {
  test(`the strips can be told apart on a screen of ${width} x ${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await enter(page);
    expect(await wide(page)).toBeLessThanOrEqual(0);
    for (const one of await page.getByTestId('strip').all()) {
      if (!(await one.isVisible())) continue;
      expect((await one.boundingBox())!.width).toBeGreaterThanOrEqual(70);
      const name = one.getByRole('button', { name: /^Mute / });
      const cut = await name.evaluate((name) => [
        name.scrollWidth - name.clientWidth,
        name.scrollHeight - name.clientHeight,
      ]);
      expect(cut, (await name.textContent())!).toEqual([0, 0]);
      expect((await one.locator('.ws-fader').boundingBox())!.height).toBeGreaterThan(130);
    }
  });
}
