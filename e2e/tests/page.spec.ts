import { readFileSync } from 'node:fs';
import { expect, type Locator, type Page, type Route, type WebSocketRoute } from '@playwright/test';
import { enter as login, glass, PIN, test, type } from './common';

/// Opens the page and goes to the map: the desk has tests of its own.
async function enter(page: Page) {
  await login(page);
  await map(page);
}

const map = (page: Page) => page.getByRole('button', { name: 'MAP', exact: true }).click();

/// How far the slider in the picture of the test plug-in's window is filled,
/// from 0 to 1.
const filled = (picture: Locator) =>
  picture.evaluate(async (image: HTMLImageElement) => {
    // Between two pictures there is none for a moment.
    while (!image.naturalWidth) await new Promise(requestAnimationFrame);
    const canvas = document.createElement('canvas');
    [canvas.width, canvas.height] = [image.naturalWidth, image.naturalHeight];
    const pen = canvas.getContext('2d')!;
    pen.drawImage(image, 0, 0);
    const row = pen.getImageData(0, canvas.height / 2, canvas.width, 1).data;
    const first = row.slice(0, 3).join();
    let wide = 0;
    const near = (at: number) =>
      [0, 1, 2].every((part) => Math.abs(row[at * 4 + part] - Number(first.split(',')[part])) < 60);
    while (wide < canvas.width && near(wide)) wide += 1;
    return wide / canvas.width;
  });

/// Moves that slider with the mouse, and lets it go.
async function slide(page: Page, picture: Locator, from: number, to: number) {
  const box = (await picture.boundingBox())!;
  const at = (part: number) => [box.x + part * box.width, box.y + box.height / 2] as const;
  await page.mouse.move(...at(from));
  await page.mouse.down();
  await page.mouse.move(...at(to), { steps: 5 });
  await page.mouse.up();
}

const row = (page: Page, name: string) =>
  page.getByTestId('row').filter({ has: page.getByRole('button', { name: `Mute ${name}`, exact: true }) });

const open = (page: Page, name: string) =>
  page.getByRole('button', { name: `Input of ${name}`, exact: true }).click();

const step = (page: Page, name: string | RegExp) =>
  page.getByRole('navigation').getByRole('button', { name });

const toMap = (page: Page) => page.getByRole('button', { name: 'BACK TO MAP' }).click();

/// How far the bar of what comes in is lit, in percent.
const arrives = async (page: Page, name: string) => {
  const bar = row(page, name).locator('.ws-level');
  return Number.parseFloat(await bar.evaluate((one: HTMLElement) => one.style.getPropertyValue('--ws-l')));
};

/// How long the source waits for the others, in milliseconds.
async function waits(page: Page) {
  const line = page.getByRole('listitem').filter({ hasText: 'čaká na ostatných' });
  return Number.parseFloat(await line.locator('strong').innerText());
}

/// What the page's lines of the last ten minutes begin with, from above.
async function height(page: Page) {
  const path = (await page.getByTestId('history').getAttribute('d')) ?? '';
  return Number.parseFloat(path.split(/[ ,]/).at(-1) ?? '');
}

test('only the PIN opens the page, and it stays open @phone', async ({ page, allowed }) => {
  const program = page.waitForResponse(/_bg\.wasm$/);
  await page.goto('/');
  // Packed and small: it goes out beside the sound. It is about 700 kB; twice
  // that would be a program built without care for its size, or not packed.
  const sent = await program;
  expect(sent.headers()['content-encoding']).toBe('gzip');
  expect((await sent.request().sizes()).responseBodySize).toBeLessThan(800_000);
  allowed.push(/401 \(Unauthorized\)/);
  const version = /^version = "(.*)"/m.exec(readFileSync('../Cargo.toml', 'utf8'))?.[1];
  await expect(page.getByText(`v${version}`, { exact: true })).toBeVisible();
  // One screen without a field to press first, also with a keyboard.
  await expect(page.getByRole('textbox')).toHaveCount(0);
  await expect(page.getByRole('button', { name: '9', exact: true })).toBeInViewport();
  await page.keyboard.type('1111');
  await expect(page.getByRole('status')).toHaveText('That is not the PIN.');
  await enter(page);
  await expect(page.getByTestId('version')).toHaveText(`v${version}`);
  await page.reload();
  await map(page);
  await expect(page.getByTestId('row')).toHaveCount(7);
  // Nothing is wider than the screen, neither here nor in a sound's own view.
  const wide = () => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  expect(await wide()).toBeLessThanOrEqual(0);
  await open(page, 'HAND 1');
  await expect(page.getByRole('heading', { name: 'HAND 1' })).toBeInViewport();
  await expect(page.getByTestId('strength')).toBeInViewport();
  expect(await wide()).toBeLessThanOrEqual(0);
  // Nor on a small tablet held upright, whose bar has the least room.
  const { width, height } = page.viewportSize() ?? { width: 0, height: 0 };
  await page.setViewportSize({ width: 744, height: 1133 });
  expect(await wide()).toBeLessThanOrEqual(0);
  await page.setViewportSize({ width, height });
  await toMap(page);
  await page.getByRole('button', { name: 'ENGINE' }).click();
  await page.getByRole('button', { name: 'LOG OUT' }).click();
  await expect(page.getByRole('group', { name: 'Keypad' })).toBeVisible();
});

test('the map shows every way, and leads into it', async ({ page }) => {
  await enter(page);
  const hands = page.getByRole('region', { name: 'HAND MICS' });
  await expect(hands).toContainText('každý sa vyčistí sám');
  await expect(hands.getByTestId('row')).toHaveCount(3);
  await expect(hands).toContainText('30 ms neskôr');
  await expect(hands).toContainText(/čaká \d+ ms/);
  // The axis of the time says where the ways begin and end.
  await expect(page.getByText('pódium', { exact: true })).toBeInViewport({ ratio: 1 });
  await expect(page.getByText(/^stream \d+ ms$/)).toBeInViewport({ ratio: 1 });
  // The word goes along every way, unless somebody wants no movement.
  await expect(hands.locator('.word').first()).toBeVisible();
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expect(hands.locator('.word').first()).toBeHidden();
  // What a device does is told where it stands on the way.
  await page.getByRole('region', { name: 'AMBIENCE' }).getByRole('button', { name: /^DUCK/ }).click();
  await expect(page.getByTestId('device')).toContainText('Ducking');
  await expect(page.getByRole('region', { name: 'AMBIENCE 1' })).toContainText('Keď hrá HAND MICS');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('region', { name: 'Map' })).toBeVisible();
});

test('a later source waits less, and that outlives a reload', async ({ page }) => {
  await enter(page);
  await open(page, 'BAND 2');
  await step(page, /^SYNC/).click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  await expect(late).toHaveValue('235.0 ms');
  const before = await waits(page);
  await page.getByRole('button', { name: 'Arrives late by: more' }).click();
  await expect(late).toHaveValue('236.0 ms');
  await expect.poll(() => waits(page)).toBeCloseTo(before - 1, 1);
  await late.fill('135,5');
  await late.press('Enter');
  await expect(late).toHaveValue('135.5 ms');
  await expect.poll(() => waits(page)).toBeCloseTo(before + 99.5, 1);
  // What is no number changes nothing.
  await late.fill('soon');
  await late.press('Enter');
  await expect(late).toHaveValue('135.5 ms');
  await toMap(page);
  await expect(page.getByRole('region', { name: 'ALREADY MASTERED' })).toContainText('136 ms neskôr');
  await page.reload();
  await map(page);
  await open(page, 'BAND 2');
  await step(page, /^SYNC/).click();
  await expect(late).toHaveValue('135.5 ms');
  await late.fill('235');
  await late.press('Enter');
  await expect.poll(() => waits(page)).toBeCloseTo(before, 1);
});

test('every sound that comes in lights its bar, muted or not @phone', async ({ page }) => {
  await enter(page);
  await expect(page.getByTestId('row').first()).toBeVisible();
  for (const name of ['HAND 1', 'HAND 2', 'BAND', 'AMBIENCE 1']) {
    // The tones come and go, at 0.12 of full scale at most.
    await expect.poll(() => arrives(page, name)).toBeGreaterThan(50);
    expect(await arrives(page, name)).toBeLessThan(80);
    await expect(row(page, name).locator('.ws-level')).toBeVisible();
  }
  const mute = page.getByRole('button', { name: 'Mute AMBIENCE 1', exact: true });
  await mute.click();
  await expect(row(page, 'AMBIENCE 1')).toContainText('MUTED');
  await expect.poll(() => arrives(page, 'AMBIENCE 1')).toBeGreaterThan(50);
  await mute.click();
  await expect(row(page, 'AMBIENCE 1')).not.toContainText('MUTED');
});

test('a muted group is seen and brought back on the map', async ({ page }) => {
  await enter(page);
  const group = page.getByRole('region', { name: 'AMBIENCE', exact: true });
  const mute = group.getByRole('button', { name: 'Mute AMBIENCE', exact: true });
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'true');
  await expect(mute).toContainText('MUTED');
  await expect(group.locator('.word')).toHaveCount(0);
  // Other programs are told what is left in the stream.
  const heard = async () => (await (await page.request.get('/api/status')).json()).heard;
  await expect.poll(heard).not.toContain('room-1');
  expect(await heard()).toContain('hand-1');
  await open(page, 'AMBIENCE 1');
  await expect(page.getByText('THE GROUP IS MUTED')).toBeVisible();
  await toMap(page);
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(heard).toContain('room-1');
  await expect(group.locator('.word')).toHaveCount(1);
});

test('what cannot be is refused with its reason', async ({ page }) => {
  await enter(page);
  await open(page, 'CG');
  await step(page, /^SYNC/).click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  await expect(late).toHaveValue('60.0 ms');
  await late.fill('600');
  await late.press('Enter');
  const why = page.getByRole('alert');
  await expect(why).toContainText('ms');
  await expect(late).toHaveValue('60.0 ms');
  await why.click();
  await expect(why).toBeHidden();
});

test('a sound that comes too strong is brought back to its point', async ({ page }) => {
  await enter(page);
  await open(page, 'HAND 2');
  const gain = page.getByLabel('Input gain');
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
  await page.getByRole('button', { name: 'THIS IS THE POINT' }).click();
  await expect(page.getByLabel('Point', { exact: true })).toHaveValue(/^-\d+\.\d LUFS$/);
  const strength = page.getByTestId('strength');
  await expect(strength).toContainText('na vyladenom bode');
  const before = await height(page);
  // Six decibels more; the whole curve goes up with them at once.
  await gain.focus();
  for (let nth = 0; nth < 60; nth++) await gain.press('ArrowUp');
  await expect(gain).toHaveAttribute('aria-valuetext', '6.0 dB');
  await expect(strength).toContainText('silnejšie');
  await expect.poll(() => height(page)).toBeLessThan(before - 15);
  const point = Number.parseFloat(await page.getByLabel('Point', { exact: true }).inputValue());
  await toMap(page);
  // One press on the map mends it. It is a move of its own once the one before
  // it is over, which is after a second and a half without another change.
  await page.waitForTimeout(1_600);
  const mend = row(page, 'HAND 2').getByRole('button', { name: /^Set the input of HAND 2 by/ });
  await expect(mend).toHaveText(/^\u2212[4-8]\.\d$/);
  await mend.click();
  await expect
    .poll(async () => {
      const now = await row(page, 'HAND 2').getByTestId('now').innerText();
      return Math.abs(Number.parseFloat(now.replace('\u2212', '-')) - point);
    })
    .toBeLessThan(3);
  await open(page, 'HAND 2');
  await expect(gain).toHaveAttribute('aria-valuetext', /^-?[0-2]\.\d dB$/);
  // It is taken back as one step, and so is each one before it.
  const undo = page.getByRole('button', { name: 'UNDO' });
  await undo.click();
  await expect(gain).toHaveAttribute('aria-valuetext', '6.0 dB');
  await undo.click();
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
  await undo.click();
  await expect(strength).toContainText('Bod ešte nie je určený');
  await expect(undo).toBeDisabled();
  // The mouse, or a finger, takes the gain along from wherever it is put on it.
  const at = await gain.boundingBox();
  if (!at) throw new Error('no fader');
  await page.mouse.move(at.x + at.width / 2, at.y + at.height * 0.8);
  await page.mouse.down();
  await page.mouse.move(at.x + at.width / 2, at.y + at.height * 0.5, { steps: 12 });
  await expect(gain).toHaveAttribute('aria-valuetext', /^[1-9]\d?\.\d dB$/);
  await page.mouse.up();
  await undo.click();
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
});

test('a move is taken back as a whole, also when its end has not arrived yet', async ({ page }) => {
  // As over a slow line: every answer is 300 ms late.
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => setTimeout(() => socket.send(message), 300));
  });
  await enter(page);
  await open(page, 'HAND 2');
  const gain = page.getByLabel('Input gain');
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
  const at = await gain.boundingBox();
  if (!at) throw new Error('no fader');
  await page.mouse.move(at.x + at.width / 2, at.y + at.height * 0.8);
  await page.mouse.down();
  await page.mouse.move(at.x + at.width / 2, at.y + at.height * 0.6, { steps: 12 });
  await expect(gain).toHaveAttribute('aria-valuetext', /^[1-9]\d?\.\d dB$/);
  await page.mouse.up();
  const undo = page.getByRole('button', { name: 'UNDO' });
  await undo.click();
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
  await expect(undo).toBeDisabled();
  // Pressed twice at once it takes two changes back, one after the other: what
  // it did itself is nobody else's change.
  await toMap(page);
  const mute = page.getByRole('button', { name: 'Mute HAND 2', exact: true });
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'true');
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'false');
  // The first is seen for the time of one answer, too short to be looked for.
  const seen = await mute.evaluateHandle((button) => {
    const pressed = () => button.getAttribute('aria-pressed');
    const seen = [pressed()];
    new MutationObserver(() => {
      if (pressed() !== seen.at(-1)) seen.push(pressed());
    }).observe(button, { attributeFilter: ['aria-pressed'] });
    return seen;
  });
  await undo.click();
  await undo.click();
  // Both are asked for: there is no third one, also before the answers are here.
  expect(await undo.isDisabled()).toBe(true);
  await expect.poll(() => seen.jsonValue()).toEqual(['false', 'true', 'false']);
  await expect(undo).toBeDisabled();
  await expect(page.getByRole('alert')).toBeHidden();
});

test('a changed microphone and one that comes too loud are to be looked at', async ({ page }) => {
  // Neither can be had from the tones of the rehearsal, so the words of the
  // engine are changed on their way here. That it says them is tested there.
  let adds = 0;
  let alone = false;
  let cut = false;
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      const told = JSON.parse(String(message));
      if (told.type === 'values') Object.assign(told.strips[0], { alone, auto_db: adds });
      if (told.type === 'status') told.cut = told.waits_ms.map((all: number[]) => all.map(() => false));
      if (told.type === 'status' && cut) told.cut[0][0] = true;
      if (told.type === 'state') Object.assign(told.strips['hand-1'], { auto: true, point_lufs: -23 });
      socket.send(JSON.stringify(told));
    });
  });
  await enter(page);
  await open(page, 'HAND 1');
  const strength = page.getByTestId('strength');
  const auto = page.getByRole('button', { name: /^AUTO:/ });
  await expect(auto).toHaveText('AUTO: HOLDS IT, ±6 dB');
  await expect(strength).not.toContainText('mikrofón je zrejme iný');
  await expect(strength).not.toContainText('orezaný');
  alone = true;
  await expect(auto).toHaveText('AUTO: HOLDS IT, ±20 dB');
  // It goes on holding what it gave when nobody says any more who speaks.
  adds = 14.6;
  alone = false;
  await expect(auto).toHaveText('AUTO: HOLDS IT, ±15 dB');
  await expect(strength).toContainText('AUTO pridáva +14.6 dB: mikrofón je zrejme iný');
  cut = true;
  await expect(strength).toContainText('prebudený a orezaný: stíš ho pri zdroji');
  cut = false;
  adds = 0;
  await expect(strength).not.toContainText('mikrofón');
});

/** Remembers the tuning; another test may have done it before. */
async function save(page: Page) {
  const key = page.getByRole('button', { name: 'SAVE', exact: true });
  if (!(await key.isEnabled())) return;
  await key.click();
  const sure = page.getByRole('button', { name: 'OVER THE OLD ONE: SURE?' });
  if (await sure.isVisible()) await sure.click();
}

test('auto brings a sound to its point by itself, and is switched off without a jump', async ({ page }) => {
  await enter(page);
  await open(page, 'HAND 1');
  const gain = page.getByLabel('Input gain');
  const strength = page.getByTestId('strength');
  const auto = page.getByRole('button', { name: /^AUTO:/ });
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
  await save(page);
  // Without a point there is nothing to hold it on.
  await expect(auto).toBeDisabled();
  await page.getByRole('button', { name: 'THIS IS THE POINT' }).click();
  await expect(strength).toContainText('na vyladenom bode');
  await gain.focus();
  for (let nth = 0; nth < 40; nth++) await gain.press('ArrowUp');
  await expect(gain).toHaveAttribute('aria-valuetext', '4.0 dB');
  await expect(strength).toContainText('silnejšie');
  await auto.click();
  await expect(auto).toHaveText('AUTO: HOLDS IT, ±6 dB');
  await expect(strength).toContainText('AUTO ho pomaly vracia na bod');
  await expect(strength).toContainText('AUTO ho tu drží', { timeout: 40_000 });
  // What a person set stays, and beside it is what AUTO does.
  await expect(gain).toHaveAttribute('aria-valuetext', '4.0 dB');
  const adds = page.getByText(/^AUTO \u2212[2-6]\.\d dB$/);
  await expect(adds).toBeVisible();
  // What was saved has none of it, and afterwards it goes on where it was: from
  // nothing it would take longer.
  await page.getByRole('button', { name: 'COMPARE: NOW' }).click();
  await expect(auto).toHaveText('AUTO: OFF');
  await expect(adds).toBeHidden();
  await page.getByRole('button', { name: 'BACK TO NOW' }).click();
  await expect(adds).toBeVisible({ timeout: 4_000 });
  await toMap(page);
  await expect(row(page, 'HAND 1').getByText('AUTO', { exact: true })).toBeVisible();
  await open(page, 'HAND 1');
  await auto.click();
  await expect(auto).toHaveText('AUTO: OFF');
  await expect(gain).toHaveAttribute('aria-valuetext', /^-?[0-2]\.\d dB$/);
  await expect(strength).toContainText('na vyladenom bode');
  const undo = page.getByRole('button', { name: 'UNDO' });
  while (await undo.isEnabled()) await undo.click();
  await expect(strength).toContainText('Bod ešte nie je určený');
  await expect(gain).toHaveAttribute('aria-valuetext', '0.0 dB');
});

test('a sound is heard from another source, and muted', async ({ page }) => {
  await enter(page);
  await open(page, 'MODERATOR');
  const wifi = page.getByRole('button', { name: 'wi-fi' });
  await wifi.click();
  await expect(wifi).toHaveAttribute('aria-pressed', 'true');
  await toMap(page);
  await expect(page.getByRole('region', { name: 'HAND MICS' })).toContainText('199 ms neskôr');
  const mute = page.getByRole('button', { name: 'Mute MODERATOR' });
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'true');
  await expect(row(page, 'MODERATOR')).toContainText('MUTED');
  // Another browser sees the same.
  const other = await page.context().newPage();
  await other.goto('/');
  await map(other);
  await expect(row(other, 'MODERATOR')).toContainText('MUTED');
  await other.close();
  await mute.click();
  await expect(row(page, 'MODERATOR')).not.toContainText('MUTED');
  await open(page, 'MODERATOR');
  await page.getByRole('button', { name: 'cable' }).click();
});

test('a device is set by hand, heard between the steps, and put back', async ({ page }) => {
  await enter(page);
  await open(page, 'MODERATOR');
  await step(page, /^EQ/).click();
  const gain = page.getByLabel('1 bell, gain').first();
  const picture = page.locator('.curve .line');
  const before = await picture.getAttribute('d');
  await gain.focus();
  await gain.press('End');
  await expect.poll(() => picture.getAttribute('d')).not.toBe(before);
  await page.getByRole('button', { name: 'RESET' }).click();
  await expect.poll(() => picture.getAttribute('d')).toBe(before);
  const on = page.getByRole('button', { name: 'Equaliser on' });
  await on.click();
  await expect(on).toHaveAttribute('aria-pressed', 'false');
  await expect(step(page, /^EQ/)).toContainText('off');
  await on.click();
  await expect(on).toHaveAttribute('aria-pressed', 'true');
  const ears = page.getByTitle('Back to the stream');
  await expect(ears).toContainText('the stream');
  await step(page, 'Listen behind the equaliser').click();
  await expect(ears).toContainText('MODERATOR');
  await ears.click();
  await expect(ears).toContainText('the stream');
});

test('plug-ins are taken out and put back, and their time stays', async ({ page }) => {
  await enter(page);
  await open(page, 'HAND 1');
  const chain = step(page, /^HAND MICS:/);
  await expect(chain).toContainText('143 ms');
  await chain.click();
  // A computer with other work misses some of them, and says so.
  await expect(page.getByTestId('health')).toHaveText(/^Beží\./);
  const on = page.getByRole('button', { name: 'Plug-ins on' });
  await on.click();
  await expect(on).toHaveText('OFF');
  await expect(chain).toContainText('off');
  await page.getByTestId('state').click();
  await expect(page.getByTestId('problems')).toContainText('switched off');
  await page.getByRole('button', { name: 'MAP' }).click();
  await expect(page.getByRole('region', { name: 'HAND MICS' })).toContainText('OFF');
  await open(page, 'HAND 1');
  await chain.click();
  await on.click();
  await expect(chain).toContainText('143 ms');
});

test('a plug-in without a window says so in the page', async ({ page }) => {
  const connections: WebSocketRoute[] = [];
  let starts = false;
  let died = false;
  await page.routeWebSocket('**/ws', (socket) => {
    connections.push(socket);
    const server = socket.connectToServer();
    server.onMessage((message) => {
      const it = JSON.parse(String(message));
      // As of an engine that has just begun: its plug-ins still load.
      if (it.type === 'status' && starts) it.chains = [];
      if (it.type === 'status' && died) for (const chain of it.chains) chain.state = 'starting';
      socket.send(JSON.stringify(it));
    });
  });
  let asked = 0;
  await page.routeWebSocket('**/ws/window', (socket) => {
    const server = socket.connectToServer();
    socket.onMessage((message) => {
      // The small ones beside it are asked for on their own.
      const it = JSON.parse(String(message));
      if (it.do === 'show' && !it.small) asked++;
      server.send(message);
    });
  });
  await enter(page);
  await open(page, 'HAND 1');
  await step(page, /^HAND MICS:/).click();
  const opens = page.getByRole('button', { name: /^Open the window/ }).first();
  await opens.click();
  const window = page.getByRole('dialog', { name: /^The window of/ });
  // The test plug-in has one on Windows only.
  await expect(window.getByRole('status')).toContainText('nepodarilo otvoriť');
  // A mixer that was gone is asked for it again, once its plug-ins are there.
  expect(asked).toBe(1);
  starts = true;
  await connections[0].close();
  await expect.poll(() => connections.length).toBe(2);
  await expect(page.getByText('The server does not answer')).toBeHidden();
  await page.waitForTimeout(2_500);
  expect(asked).toBe(1);
  starts = false;
  await expect.poll(() => asked).toBe(2);
  await expect(window.getByRole('status')).toContainText('nepodarilo otvoriť');
  // Not when the plug-in alone was gone: it may have died of its window, and would again.
  const dies = async () => {
    died = true;
    await expect(opens).toBeDisabled();
  };
  const runs = async () => {
    died = false;
    await expect(opens).toBeEnabled();
    await page.waitForTimeout(500);
  };
  await dies();
  await runs();
  expect(asked).toBe(2);
  // Somebody who wants it gets it once it can be had.
  await dies();
  await window.getByRole('button', { name: 'RELOAD' }).click();
  await expect(window).toContainText('Okno sa otvára');
  expect(asked).toBe(2);
  await runs();
  expect(asked).toBe(3);
  await window.getByRole('button', { name: 'CLOSE' }).click();
  await expect(window).toBeHidden();
  await opens.click();
  await page.keyboard.press('Escape');
  await expect(window).toBeHidden();
  // It was the window's key, not the map's.
  await expect(opens).toBeVisible();
});

// On a computer with Windows, where the test plug-in's window is a slider for
// its gain, 200 x 40.
test("a plug-in's own window is worked in the page @windows", async ({ page }) => {
  await enter(page);
  await page.getByRole('button', { name: 'SAVE', exact: true }).click();
  await open(page, 'HAND 1');
  await step(page, /^HAND MICS:/).click();
  await page.getByRole('button', { name: /^Open the window/ }).first().click();
  const window = page.getByRole('dialog', { name: /^The window of/ });
  const picture = window.getByRole('img');
  await expect(picture).toBeVisible();
  // As the rehearsal sets it.
  await expect.poll(() => filled(picture)).toBeCloseTo(0.9, 1);
  const box = (await picture.boundingBox())!;
  const at = (part: number) => [box.x + part * box.width, box.y + box.height / 2] as const;
  await page.mouse.move(...at(0.5));
  await page.mouse.down();
  await page.mouse.move(...at(0.7), { steps: 5 });
  await page.mouse.move(...at(0.8), { steps: 5 });
  await page.mouse.up();
  await expect.poll(() => filled(picture)).toBeCloseTo(0.8, 1);

  // Two look at one window: while one holds something, the other only watches,
  // and what is held is let go when that one is gone.
  const other = await page.context().newPage();
  await other.goto('/');
  await map(other);
  await open(other, 'HAND 1');
  await step(other, /^HAND MICS:/).click();
  await other.getByRole('button', { name: /^Open the window/ }).first().click();
  const theirs = other.getByRole('dialog', { name: /^The window of/ });
  await expect(theirs.getByRole('img')).toBeVisible();
  const place = (await theirs.getByRole('img').boundingBox())!;
  const beside = (part: number) => [place.x + part * place.width, place.y + place.height / 2] as const;
  await other.mouse.move(...beside(0.8));
  await other.mouse.down();
  await other.mouse.move(...beside(0.6), { steps: 5 });
  await expect.poll(() => filled(picture)).toBeCloseTo(0.6, 1);
  await page.mouse.move(...at(0.3), { steps: 5 });
  // As long as a finger rests on it, and it can still be read after that.
  await page.mouse.click(...at(0.3), { delay: 500 });
  await expect(window.getByRole('status')).toContainText('drží niekto iný');
  expect(await filled(picture)).toBeCloseTo(0.6, 1);
  await other.close();
  // The server hears a moment later that they are gone; until then a press is
  // still refused, and whoever works here takes it once more.
  await expect(async () => {
    await page.mouse.move(...at(0.6));
    await page.mouse.down();
    await page.mouse.move(...at(0.8), { steps: 5 });
    await page.mouse.up();
    await expect.poll(() => filled(picture), { timeout: 2_000 }).toBeCloseTo(0.8, 1);
  }).toPass();

  // It is the plug-in that changed, not the picture: a new look shows the same.
  await window.getByRole('button', { name: 'CLOSE' }).click();
  await page.getByRole('button', { name: /^Open the window/ }).first().click();
  await expect(picture).toBeVisible();
  await expect.poll(() => filled(picture)).toBeCloseTo(0.8, 1);

  // What was saved before all that is still there, in a plug-in beside it.
  await window.getByRole('button', { name: 'CLOSE' }).click();
  await page.getByRole('button', { name: 'COMPARE: NOW' }).click();
  await expect(page.getByRole('button', { name: 'COMPARE: SAVED' })).toBeVisible();
  const opens = page.getByRole('button', { name: /^Open the window/ }).first();
  await expect(opens).toBeDisabled();
  await page.getByRole('button', { name: 'USE THE SAVED ONE' }).click();
  await opens.click();
  await expect(picture).toBeVisible();
  await expect.poll(() => filled(picture)).toBeCloseTo(0.9, 1);
});

test("a plug-in's window is worked with a finger @windows @finger", async ({ page }) => {
  await enter(page);
  await page.getByRole('button', { name: 'MASTERING', exact: true }).tap();
  await page.getByRole('button', { name: /^Open the window of/ }).first().tap();
  const window = page.getByRole('dialog', { name: /^The window of/ });
  const picture = window.getByRole('img');
  await expect(picture).toBeVisible();
  const box = (await picture.boundingBox())!;
  const middle = box.y + box.height / 2;
  // A tap puts it where the finger was.
  await page.touchscreen.tap(box.x + 0.7 * box.width, middle);
  await expect.poll(() => filled(picture)).toBeCloseTo(0.7, 1);
  await (await glass(page)).drag([[box.x + 0.6 * box.width, middle]], [-0.3 * box.width, 0]);
  await expect.poll(() => filled(picture)).toBeCloseTo(0.3, 1);
  await window.getByRole('button', { name: 'CLOSE' }).tap();
  await expect(window).toBeHidden();
});

// The windows of all plug-ins of a group are seen small; only who opens one large
// works in it. An open window costs as much as many plug-ins, so there is only
// ever one for the small pictures, and none once they are there.
test('the plug-ins of a group are seen as they are @windows', async ({ page }) => {
  // One window after the other, and all of them twice.
  test.setTimeout(120_000);
  let [open, most] = [0, 0];
  page.on('websocket', (socket) => {
    if (!socket.url().endsWith('/ws')) return;
    socket.on('framereceived', ({ payload }) => {
      const { chains } = JSON.parse(String(payload));
      if (!chains) return;
      open = chains.filter((chain: { window?: object }) => chain.window).length;
      most = Math.max(most, open);
    });
  });
  await enter(page);
  await save(page);
  const compare = page.getByRole('button', { name: 'COMPARE: NOW' });
  await page.getByRole('button', { name: 'MASTERING' }).click();
  const shots = page.getByRole('button', { name: /^Open the window of/ });
  await expect(shots).toHaveCount(3);
  const small = shots.nth(0).locator('img');
  for (let nth = 0; nth < 3; nth++) {
    await expect(shots.nth(nth).locator('img')).toBeVisible({ timeout: 30_000 });
  }
  await expect.poll(() => open).toBe(0);
  expect(most).toBe(1);

  await shots.nth(0).click();
  const large = page.getByRole('dialog', { name: /^The window of/ });
  await expect(large.getByRole('img')).toBeVisible();
  await large.getByRole('button', { name: 'CLOSE' }).click();
  await expect(large).toBeHidden();
  await expect(small).toBeVisible();

  // Another one, and the picture of its neighbour stays.
  await shots.nth(2).click();
  await expect(large.getByRole('img')).toBeVisible();
  await large.getByRole('button', { name: 'CLOSE' }).click();
  await expect(shots.nth(1).locator('img')).toBeVisible();
  // Nobody has changed anything by looking.
  await expect(page.getByRole('alert')).toBeHidden();
  await expect(compare).toBeDisabled();

  // What somebody else does in the large one is seen in the small one, which is
  // never opened anew for it.
  await expect.poll(() => filled(small)).toBeCloseTo(0.9, 1);
  const other = await page.context().newPage();
  await other.goto('/');
  await map(other);
  await other.getByRole('button', { name: 'MASTERING' }).click();
  await other.getByRole('button', { name: /^Open the window of/ }).nth(0).click();
  const theirs = other.getByRole('dialog', { name: /^The window of/ });
  await expect(theirs.getByRole('img')).toBeVisible();
  await slide(other, theirs.getByRole('img'), 0.8, 0.4);
  await expect.poll(() => filled(small)).toBeCloseTo(0.4, 1);
  await theirs.getByRole('button', { name: 'CLOSE' }).click();
  await other.close();
  // And now there is something to compare, and to go back to.
  await compare.click();
  await page.getByRole('button', { name: 'USE THE SAVED ONE' }).click();
  await expect.poll(() => filled(small), { timeout: 30_000 }).toBeCloseTo(0.9, 1);
});

test('of an engine from before the mastering page only what it knows is shown', async ({ page }) => {
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      const said = JSON.parse(String(message));
      delete said.spectra;
      for (const chain of said.chains ?? []) delete chain.plugins;
      socket.send(JSON.stringify(said));
    });
  });
  await enter(page);
  await page.getByRole('button', { name: 'MASTERING' }).click();
  // A look at a window would be work in it for that engine.
  const shots = page.getByRole('button', { name: /^Open the window of/ });
  await expect(shots).toHaveText(Array(3).fill('Ťuknutím otvoríš jeho okno'));
  await expect(page.getByRole('button', { name: 'LEARN ALL' })).toBeDisabled();
  await expect(page.getByTestId('loudness').getByTestId('behind')).toHaveAttribute('d', /^M[\d.,]+ L/);
  await expect(page.getByTestId('spectrum')).toBeHidden();
});

// Both microphones of the moderator hear the same hiss, the second one 169 ms
// later: as late as both of them are set.
test('how late a source arrives is measured against another one that hears the same @phone', async ({ page }) => {
  test.setTimeout(150_000);
  await enter(page);
  await open(page, 'MODERATOR');
  await step(page, /^SYNC/).click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  await expect(late).toHaveValue('30.0 ms');
  const others = page.getByRole('group', { name: 'Measure against' });
  // The other one of the same person comes first, then one of each strip.
  await expect(others.getByRole('button').first()).toHaveText('MODERATOR: wi-fi');
  await expect(others.getByRole('button')).toHaveCount(7);
  const said = page.locator('.lag').getByRole('status');

  // Pressed again, it is called off. What was found before on another page is
  // gone with it.
  const against = others.getByRole('button', { name: 'MODERATOR: wi-fi' });
  await against.click();
  await expect(against).toHaveAttribute('aria-pressed', 'true');
  await expect(said).toContainText('Počúvam tento zdroj aj MODERATOR: wi-fi');
  await against.click();
  await expect(against).toHaveAttribute('aria-pressed', 'false');
  await expect(said).toContainText('Smixer to vie zmerať');

  await against.click();
  await expect(said).toContainText(
    'o 169.0 ms skôr než do MODERATOR: wi-fi, a tak sú aj nastavené (MODERATOR: wi-fi 199.0 ms, tento zdroj 30.0 ms).',
    { timeout: 60_000 },
  );
  const take = page.getByRole('button', { name: /^TAKE/ });
  await expect(take).toBeHidden();
  await late.fill('100');
  await late.press('Enter');
  await expect(said).toContainText('tento zdroj má mať 30.0 ms; nastavené je 100.0 ms.');
  const wide = () => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  expect(await wide()).toBeLessThanOrEqual(0);
  await take.click();
  await expect(late).toHaveValue('30.0 ms');
  await expect(take).toBeHidden();
});

test('what was saved is heard beside what is set now @phone', async ({ page }) => {
  await enter(page);
  const key = (name: string | RegExp) => page.getByRole('button', { name, exact: true });
  const line = page.getByTestId('saved');
  await open(page, 'BAND 2');
  await step(page, /^SYNC/).click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  const before = await late.inputValue();
  await save(page);
  // There is nothing to compare yet.
  await expect(key('COMPARE: NOW')).toBeDisabled();
  await expect(line).toBeHidden();
  await late.fill('200');
  await late.press('Enter');
  await key('COMPARE: NOW').click();
  await expect(key('COMPARE: SAVED')).toHaveAttribute('aria-pressed', 'true');
  await expect(line).toContainText(/V streame hrá zvuk uložený \d+\. \d+\. o \d+:\d\d/);
  await expect(late).toHaveValue(before);
  const wide = () => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  expect(await wide()).toBeLessThanOrEqual(0);
  // What is heard is not changed by the way.
  await late.fill('100');
  await late.press('Enter');
  await expect(page.getByRole('alert')).toContainText('the saved tuning is heard');
  await expect(late).toHaveValue(before);
  await expect(key('SAVE')).toBeDisabled();
  await key('BACK TO NOW').click();
  await expect(late).toHaveValue('200.0 ms');
  await expect(line).toBeHidden();
  // The saved one for good, which no UNDO crosses. It changes places with the
  // one of now, so that the same two keys bring that back.
  await expect(key('UNDO')).toBeEnabled();
  const change = async () => {
    await key('COMPARE: NOW').click();
    await key('USE THE SAVED ONE').click();
    await expect(line).toBeHidden();
  };
  await change();
  await expect(late).toHaveValue(before);
  await expect(key('UNDO')).toBeDisabled();
  await change();
  await expect(late).toHaveValue('200.0 ms');
  await change();
  await expect(late).toHaveValue(before);
  await save(page);
  await expect(key('COMPARE: NOW')).toBeDisabled();
});

test('the mastering of a group is on one page, and its plug-ins learn beside the sound @phone', async ({ page }) => {
  await enter(page);
  await save(page);
  const key = (name: string | RegExp) => page.getByRole('button', { name, exact: true });
  await key('MASTERING').click();
  const master = page.getByRole('region', { name: 'Mastering of HAND MICS' });
  await expect(master.getByTestId('input')).toHaveCount(4);
  await expect(master.getByTestId('input').nth(2)).toContainText('mešká 30.0 ms');
  // The plug-in of the one voice comes before the two of the group, which share
  // a chain. Each of the three has the picture of its window taken.
  const cards = master.getByRole('article');
  await expect(cards).toHaveCount(3);
  await expect(cards.nth(0)).toContainText('HAND 1');
  await expect(cards.nth(1)).toContainText('Stišujú spolu');
  await expect(cards.nth(2)).toContainText('Stišujú spolu');
  await expect(cards.getByText('Ťuknutím otvoríš jeho okno')).toHaveCount(0);
  const wide = () => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  expect(await wide()).toBeLessThanOrEqual(0);
  // The name of a picture and its legend are one line over it.
  const first = await master.getByTestId('loudness').getByRole('heading').boundingBox();
  expect(first?.height).toBeLessThan(60);
  // How loud it came and left is a line that grows.
  await expect(master.getByTestId('out')).toContainText(/\d+\.\d LUFS|\d+\.\dLUFS/);
  const loudness = master.getByTestId('loudness');
  await expect(loudness.getByTestId('behind')).toHaveAttribute('d', /^M[\d.,]+ L/);
  // How strong it is by frequency, and what the lines say where somebody points.
  const spectrum = master.getByTestId('spectrum');
  for (const side of ['before', 'behind']) {
    const line = spectrum.getByTestId(side);
    await expect(line).toHaveAttribute('d', /^M0\.00,[\d.]+ (L[\d.]+,[\d.]+ ){55}L100\.00,[\d.]+ $/);
  }
  await expect(spectrum.getByRole('heading')).toHaveText(/pred\s*po$/);
  await spectrum.locator('.scr').hover();
  await expect(spectrum.getByRole('heading')).toContainText(/7\d\d Hz: pred −?\d+\.\d, po −?\d+\.\d dB/);
  await loudness.locator('.scr').hover();
  await expect(spectrum.getByRole('heading')).toHaveText(/pred\s*po$/);

  // The headphones hear it without what the plug-ins do.
  const ears = page.getByTitle('Back to the stream');
  await key('Listen to HAND MICS without devices, as loud').click();
  await expect(ears).toContainText('HAND MICS, without its devices, as loud');
  await key('Listen to HAND MICS with devices').click();
  await expect(ears).toContainText('HAND MICS, with its devices');
  await key('Listen to HAND MICS with devices').click();
  await expect(ears).toContainText('the stream');

  // All of them learn; the stream has the sound of before until somebody has
  // heard the other one.
  const lessons = master.getByTestId('lessons');
  await key('LEARN ALL').click();
  await expect(lessons).toContainText('Pluginy sa učia');
  await expect(key('SAVE')).toBeDisabled();
  // Whoever is elsewhere is told why.
  await expect(page.getByTestId('learns')).toBeHidden();
  await key('MAP').click();
  await expect(page.getByTestId('learns')).toContainText('Pluginy sa práve učia');
  expect(await wide()).toBeLessThanOrEqual(0);
  await key('SHOW THEM').click();
  await lessons.getByRole('button', { name: 'CANCEL' }).click();
  await expect(lessons).toBeHidden();
  await key('LEARN ALL').click();
  await expect(lessons).toContainText('Naučené.', { timeout: 40_000 });
  const lesson = cards.nth(0).getByTestId('lesson');
  await expect(lesson).toContainText('Nanovo naučený pri');
  await expect(lesson).toContainText('times 0.500');
  // Those that learned let less through all the time, which is no turning down.
  const lowers = cards.nth(0).getByTestId('lowers').locator('strong');
  const most = async () => {
    let most = 0;
    for (let look = 0; look < 20; look++) {
      most = Math.max(most, Number.parseFloat(await lowers.innerText()));
      await page.waitForTimeout(100);
    }
    return most;
  };
  const line = page.getByTestId('saved');
  await key('HEAR IT IN THE STREAM').click();
  await expect(line).toContainText('čo sa pluginy naučili');
  expect(await most()).toBeLessThan(2);
  await key('BACK TO NOW').click();
  await expect(line).toBeHidden();
  expect(await most()).toBeLessThan(2);
  await key('COMPARE: NOW').click();
  await key('USE WHAT THEY LEARNED').click();
  await expect(line).toBeHidden();
  await expect(cards.nth(0).getByTestId('learned')).toContainText(/Učil sa .* LUFS\. Vstup sedí\./);
  // What was before took its place, and comes back in the same way.
  await key('COMPARE: NOW').click();
  await key('USE THE SAVED ONE').click();
  await expect(line).toBeHidden();
  await expect(cards.nth(0).getByTestId('learned')).not.toContainText('Učil sa');
  expect(await most()).toBeLessThan(2);
});

test('switching off wants a second press, and on again is on', async ({ page }) => {
  await enter(page);
  const engine = page.getByRole('button', { name: 'ENGINE', exact: true });
  await engine.click();
  await page.getByRole('button', { name: 'SWITCH OFF' }).click();
  await expect(page.getByTestId('state')).not.toHaveText('SWITCHED OFF');
  await page.getByRole('button', { name: /SURE\?/ }).click();
  await expect(page.getByTestId('state')).toHaveText('SWITCHED OFF');
  await page.getByRole('button', { name: 'MAP' }).click();
  // Nothing sounds, so nothing is lit: not the last levels, and not a page
  // that comes only now.
  const levels = () =>
    page
      .locator('.ws-level')
      .evaluateAll((all) => all.map((one) => (one as HTMLElement).style.getPropertyValue('--ws-l')));
  const dark = async () => {
    // A bar for each row and two for the stream.
    const rows = await page.getByTestId('row').count();
    await expect.poll(levels).toEqual(Array(rows + 2).fill('0.00%'));
    await expect(page.getByTestId('integrated')).not.toHaveText(/\d/);
    await expect(page.getByTestId('stream')).toHaveText('\u2212\u221e');
    await expect(row(page, 'BAND').getByTestId('now')).toHaveText('<\u221240.0');
    // Plug-ins that nobody asks for anything do not fail.
    await expect(page.getByText('FAILS')).toHaveCount(0);
  };
  await dark();
  await page.reload();
  await map(page);
  await expect(page.getByTestId('state')).toHaveText('SWITCHED OFF');
  await dark();
  // A plug-in of it says why there is nothing to see.
  await row(page, 'HAND 1').locator('..').getByRole('button', { name: /SX-TESTPLUG/ }).first().click();
  await expect(page.getByTestId('health')).toHaveText('Mixér je vypnutý. Pluginy sa spustia s ním.');
  await expect(page.getByText('Koľko času potrebuje, sa ukáže, keď beží.')).toBeVisible();
  await expect(page.getByText('Nepotrebuje žiadny čas')).toHaveCount(0);
  await toMap(page);
  await engine.click();
  await page.getByRole('button', { name: 'SWITCH ON' }).click();
  await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/, {
    timeout: 30_000,
  });
  await page.getByRole('button', { name: 'MAP' }).click();
  await expect(page.getByTestId('integrated')).toHaveText(/^\u2212\d+\.\d$/);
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
  // What is under somebody's finger meanwhile is the same afterwards.
  const leave = async () => {
    frozen = true;
    await expect(gone).toBeVisible();
    frozen = false;
    await expect(gone).toBeHidden();
    await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/);
  };
  await page.getByRole('button', { name: 'MASTERING', exact: true }).click();
  // The line of the last half minute.
  const line = async () => (await page.getByTestId('loudness').getByTestId('before').getAttribute('d'))!.length;
  await expect.poll(line).toBeGreaterThan(150);
  const before = await line();
  await leave();
  expect(await line()).toBeGreaterThanOrEqual(before);
  await map(page);
  await open(page, 'HAND 1');
  const field = await page.getByTestId('strength').elementHandle();
  await leave();
  expect(await field!.evaluate((one) => one.isConnected)).toBe(true);
});

test('a mixer that comes back as another one is shown as that one', async ({ page }) => {
  const connections: WebSocketRoute[] = [];
  await page.routeWebSocket('**/ws', (socket) => {
    connections.push(socket);
    const server = socket.connectToServer();
    server.onMessage((message) => {
      const it = JSON.parse(String(message));
      // As with a site file that gives the first voice to the hall.
      if (it.type === 'desk' && connections.length === 2) it.strips[0].led_by_hall = true;
      socket.send(JSON.stringify(it));
    });
  });
  await login(page);
  const input = page.getByRole('button', { name: 'Input of HAND 1' });
  await expect(input).toBeVisible();
  await expect(input).not.toContainText('HALL');
  await page.getByRole('button', { name: 'Select HAND 2' }).click();
  const sheet = page.getByRole('region', { name: 'The way of HAND 2' });
  await expect(sheet).toBeVisible();
  await connections[0].close();
  await expect(input).toContainText('HALL');
  // It was the second strip, and that may be another one now.
  await expect(sheet).toBeHidden();
  // So may the plug-in be whose window is open.
  await map(page);
  await open(page, 'HAND 1');
  await step(page, /^HAND MICS:/).click();
  await page.getByRole('button', { name: /^Open the window/ }).first().click();
  const window = page.getByRole('dialog', { name: /^The window of/ });
  await expect(window).toBeVisible();
  await connections[1].close();
  await expect(window).toBeHidden();
});

test('a value that is typed only in part when its field goes away is not set', async ({ page }) => {
  const connections: WebSocketRoute[] = [];
  const sent: string[] = [];
  await page.routeWebSocket('**/ws', (socket) => {
    connections.push(socket);
    const server = socket.connectToServer();
    socket.onMessage((message) => {
      sent.push(String(message));
      server.send(message);
    });
    server.onMessage((message) => {
      const it = JSON.parse(String(message));
      // Another mixer, which draws the page anew.
      if (it.type === 'desk' && connections.length === 2) it.strips[0].led_by_hall = true;
      socket.send(JSON.stringify(it));
    });
  });
  await enter(page);
  await open(page, 'BAND 2');
  await step(page, /^SYNC/).click();
  const late = page.getByLabel('Arrives late by', { exact: true });
  await expect(late).toBeVisible();
  const field = await late.elementHandle();
  await late.fill('7');
  const before = sent.length;
  await connections[0].close();
  await expect.poll(() => field!.evaluate((one) => one.isConnected)).toBe(false);
  await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/);
  await page.waitForTimeout(500);
  expect(sent.slice(before)).toEqual([]);
});

test('a page that stays open over an update loads itself anew, once', async ({ page }) => {
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      // As a server of the next version says it.
      socket.send(String(message).replace(/"version":"[^"]*"/, '"version":"99.0.0"'));
    });
  });
  let loaded = 0;
  page.on('load', () => loaded++);
  await enter(page);
  await expect.poll(() => loaded).toBe(2);
  // It is still logged in, and hears the same version again without loading anew.
  await expect(page.getByTestId('state')).toHaveText(/ALL IS WELL|LOOK HERE|SOMETHING IS WRONG/);
  await expect(page.getByTestId('stream')).toHaveText(/\d/);
  expect(loaded).toBe(2);
});

test('a page whose program does not come says so, and comes with the next try @phone', async ({ page, allowed }) => {
  // As on a network that breaks: the page is there, and what it is made of is not.
  allowed.push(/ERR_FAILED/, /the page did not load/);
  for (const missing of ['**/wstack-load.js', '**/sx-ui-*.js', '**/*.wasm']) {
    await page.route(missing, (route) => route.abort());
    await page.goto('/');
    const failed = page.getByRole('alert');
    await expect(failed, missing).toContainText('Stránka smixera sa nenačítala.');
    await expect(page.locator('#loading')).toBeHidden();
    await page.unroute(missing);
    await failed.getByRole('link', { name: 'TRY AGAIN' }).click();
    await expect(page.getByRole('group', { name: 'Keypad' })).toBeVisible();
    await expect(page.locator('#loading, #failed')).toHaveCount(0);
  }
});

test('a page whose server does not answer yet says so, and goes on when it does @phone', async ({ page, allowed }) => {
  // The program may come from the browser itself while the network is gone.
  allowed.push(/ERR_FAILED/);
  let session: 'hangs' | 'fails' | 'answers' = 'hangs';
  const asked: Route[] = [];
  await page.route('**/api/session', async (route) => {
    if (session === 'fails') await route.abort();
    else if (session === 'answers') await route.continue();
    else asked.push(route);
  });
  await page.goto('/');
  await expect(page.getByRole('status')).toContainText('Server smixera neodpovedá');
  // The answer comes after all, and only the one to the first question: a browser keeps every
  // further question for the same back while that one is open.
  await page.waitForTimeout(2_000);
  await asked[0].continue();
  await expect(page.getByRole('group', { name: 'Keypad' })).toBeVisible();
  session = 'fails';
  await page.reload();
  await expect(page.getByRole('status')).toContainText('Server smixera neodpovedá');
  session = 'answers';
  await expect(page.getByRole('group', { name: 'Keypad' })).toBeVisible();
  await expect(page.getByText('Server smixera neodpovedá')).toHaveCount(0);
});

test('a login that the server does not answer is told, and the desk opens as soon as it can', async ({ page, allowed }) => {
  allowed.push(/ERR_FAILED/);
  await page.goto('/');
  await page.route('**/api/login', () => {});
  await type(page, PIN);
  await expect(page.getByRole('status')).toHaveText('The server does not answer.');
  // The PIN is taken now, and what comes behind it does not.
  await page.unroute('**/api/login');
  await page.route('**/api/session', (route) => route.abort());
  await type(page, PIN);
  await expect(page.getByRole('status')).toContainText('Server smixera neodpovedá');
  await expect(page.getByRole('group', { name: 'Keypad' })).toBeHidden();
  // Of a mixer that nothing is known of yet nothing is said.
  await expect(page.getByTestId('state')).toBeHidden();
  await page.unroute('**/api/session');
  await expect(page.getByTestId('stream')).toHaveText(/\d/);
});

test('a browser keeps the program, and asks for the page itself', async ({ page }) => {
  await page.goto('/');
  const first = await page.request.get('/');
  expect(first.headers()['content-security-policy']).toContain("frame-ancestors 'none'");
  expect(first.headers()['cache-control']).toBe('no-cache');
  const mark = first.headers()['etag'];
  expect((await page.request.get('/', { headers: { 'If-None-Match': mark } })).status()).toBe(304);
  const { js, wasm } = await page.locator('script[data-wasm]').evaluate((one) => ({ ...(one as HTMLElement).dataset }));
  for (const file of [js, wasm]) {
    const kept = await page.request.get(file!);
    expect(kept.headers()['cache-control'], file).toContain('immutable');
  }
});

test('the stream says its target, and is green only near it @phone', async ({ page }) => {
  let loud: number | null = null;
  await page.routeWebSocket('**/ws', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((message) => {
      const said = JSON.parse(String(message));
      if (said.type === 'values') said.stream.sound.loud.short_term = loud;
      socket.send(JSON.stringify(said));
    });
  });
  await enter(page);
  const number = page.getByTestId('stream');
  await expect(page.getByRole('complementary', { name: 'Stream' })).toContainText('cie\u013e \u221219');
  const GREEN = 'rgb(47, 199, 154)';
  for (const [value, text, near] of [
    [-26.1, '\u221226.1', false],
    [-19.96, '\u221220.0', true],
    [-20.1, '\u221220.1', false],
    [-18, '\u221218.0', true],
    [-17.8, '\u221217.8', false],
    [null, '\u2212\u221e', false],
  ] as const) {
    loud = value;
    await expect(number).toHaveText(text);
    if (near) await expect(number).toHaveCSS('color', GREEN);
    else await expect(number).not.toHaveCSS('color', GREEN);
  }
});

test('what the headphones get is heard in the browser too @phone', async ({ page }) => {
  const connections: WebSocketRoute[] = [];
  const pages: WebSocketRoute[] = [];
  await page.routeWebSocket('**/ws', (socket) => {
    pages.push(socket);
    socket.connectToServer();
  });
  let deaf = false;
  await page.routeWebSocket('**/ws/listen', (socket) => {
    connections.push(socket);
    const server = socket.connectToServer();
    server.onMessage((message) => {
      if (!deaf) socket.send(message);
    });
  });
  await enter(page);
  const key = page.getByRole('button', { name: 'Listen in this browser' });
  const line = page.getByTestId('hearing');
  await expect(line).toBeHidden();
  // What the player says of itself (player.js of wstack-listen).
  type Player = { running: boolean; limited: boolean; played: number; level: number; error: string | null };
  const player = () =>
    page.evaluate(() => (window as unknown as { __listen: () => Player | null }).__listen());
  const played = async () => (await player())?.played ?? 0;
  await key.click();
  await expect(key).toHaveAttribute('aria-pressed', 'true');
  await expect(line).toContainText('Počuješ to isté, čo hrá v slúchadlách');
  await expect.poll(played).toBeGreaterThan(100);
  expect(await player()).toMatchObject({ running: true, limited: true, error: null });
  await expect.poll(async () => (await player())?.level).toBeGreaterThan(-50);
  await page.getByLabel('VOLUME').fill('0.2');

  // It goes on by itself when the connection was gone.
  expect(connections).toHaveLength(1);
  await connections[0].close();
  await expect(line).toContainText('Spojenie vypadlo');
  await expect(line).toContainText('Počuješ to');
  expect(connections).toHaveLength(2);
  const before = await played();
  await expect.poll(played).toBeGreaterThan(before + 50);
  // The same when nothing comes any more though nobody said goodbye.
  deaf = true;
  await expect(line).toContainText('Spojenie vypadlo');
  deaf = false;
  await expect(line).toContainText('Počuješ to');
  // The connection of the page itself is none of its business.
  const heard = connections.length;
  await pages[0].close();
  await expect(page.getByRole('alert').filter({ hasText: 'does not answer' })).toBeVisible();
  await expect.poll(() => pages.length).toBe(2);
  await expect(page.getByRole('alert')).toBeHidden();
  await expect(key).toHaveAttribute('aria-pressed', 'true');
  await expect(line).toContainText('Počuješ to');
  expect(connections).toHaveLength(heard);

  await page.getByRole('button', { name: 'ENGINE', exact: true }).click();
  await page.getByRole('button', { name: 'SWITCH OFF' }).click();
  await page.getByRole('button', { name: /SURE\?/ }).click();
  await expect(line).toContainText('mixér je vypnutý');
  await page.getByRole('button', { name: 'SWITCH ON' }).click();
  await expect(line).toContainText('Počuješ to', { timeout: 30_000 });

  await key.click();
  await expect(key).toHaveAttribute('aria-pressed', 'false');
  await expect(line).toBeHidden();
  expect(await player()).toBeNull();
});

test('a browser that cannot play what comes is told so, and stops asking', async ({ page, allowed }) => {
  allowed.push(/\[listen\] EncodingError/);
  // It says that it can, and then takes no packet: some do.
  await page.addInitScript(() => {
    window.AudioDecoder = class extends window.AudioDecoder {
      private tell: WebCodecsErrorCallback;
      constructor(init: AudioDecoderInit) {
        super(init);
        this.tell = init.error;
      }
      decode() {
        this.close();
        this.tell(new DOMException('Decoding error.', 'EncodingError'));
      }
    };
  });
  let opened = 0;
  const open = new Set<WebSocketRoute>();
  await page.routeWebSocket('**/ws/listen', (socket) => {
    opened++;
    open.add(socket);
    const server = socket.connectToServer();
    socket.onClose(() => {
      open.delete(socket);
      server.close();
    });
  });
  await enter(page);
  const key = page.getByRole('button', { name: 'Listen in this browser' });
  await key.click();
  await expect(page.getByTestId('hearing')).toContainText('prehrať nevie');
  await expect(key).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => open.size).toBe(0);
  expect(opened).toBe(1);
});
