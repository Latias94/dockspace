import { test, expect } from '@playwright/test';

const canvas = page => page.locator('#dockspace-canvas');
const state = page => canvas(page).evaluate(element => JSON.parse(element.dataset.dockspaceState));
const pane = (snapshot, item) => snapshot.panes.find(pane => pane.item === item);
const topology = snapshot => snapshot.panes.map(({ contentRect, ...pane }) => pane);

async function open(page, { renderer } = {}) {
  const params = new URLSearchParams({ test: '1' });
  if (renderer) params.set('renderer', renderer);
  await page.goto(`demo/egui/?${params}`);
  await expect(page.locator('#demo-status')).toHaveAttribute('data-state', 'ready', { timeout: 20_000 });
  await expect.poll(async () => (await state(page)).tabs.length).toBe(8);
  await expect.poll(async () => (await state(page)).tabPreset).toBe('Rounded');
}

async function point(page, rect) {
  return canvas(page).evaluate((element, rect) => {
    const box = element.getBoundingClientRect();
    // AccessKit bounds use egui points; its root carries the physical-pixel transform.
    const scale = JSON.parse(element.dataset.dockspaceState).pixelsPerPoint;
    return {
      x: box.x + (rect[0] + rect[2]) / 2 * scale * box.width / element.width,
      y: box.y + (rect[1] + rect[3]) / 2 * scale * box.height / element.height,
    };
  }, rect);
}

async function clickControl(page, label) {
  const control = (await state(page)).controls
    .filter(node => node.label === label && node.role !== 'Label')
    .sort((a, b) => a.rect[1] - b.rect[1])[0];
  expect(control, `presented control ${label}`).toBeTruthy();
  const position = await point(page, control.rect);
  await page.mouse.click(position.x, position.y);
}

async function presentedPointer(page, position, down) {
  await expect.poll(() => canvas(page).evaluate((element, { position, down }) => {
    const snapshot = JSON.parse(element.dataset.dockspaceState);
    const box = element.getBoundingClientRect();
    const pointer = snapshot.input.pointer;
    return pointer !== null && snapshot.input.primaryDown === down
      && Math.abs(box.x + pointer[0] * snapshot.pixelsPerPoint * box.width / element.width - position.x) < 1
      && Math.abs(box.y + pointer[1] * snapshot.pixelsPerPoint * box.height / element.height - position.y) < 1;
  }, { position, down })).toBe(true);
}

async function startDrag(page, label, destination) {
  let source;
  await expect.poll(async () => {
    const snapshot = await state(page);
    const tab = snapshot.tabs.find(candidate => candidate.label === label);
    if (!tab) return false;
    const next = await point(page, tab.rect);
    const before = snapshot.frames;
    await page.mouse.move(next.x, next.y);
    await expect.poll(async () => (await state(page)).frames).toBeGreaterThan(before);
    const settled = (await state(page)).tabs.find(candidate => candidate.label === label);
    if (!settled) return false;
    const after = await point(page, settled.rect);
    source = after;
    return Math.abs(after.x - next.x) < 0.5 && Math.abs(after.y - next.y) < 0.5;
  }).toBe(true);
  await page.mouse.down();
  await presentedPointer(page, source, true);
  await page.mouse.move((source.x + destination.x) / 2, (source.y + destination.y) / 2);
  await expect.poll(async () => (await state(page)).activeGesture).toBe(true);
  await page.mouse.move(destination.x, destination.y);
  await presentedPointer(page, destination, true);
  await expect.poll(async () => (await state(page)).activeGesture).toBe(true);
}

async function mergeLeft(page, label, expected) {
  const snapshot = await state(page);
  const destination = await point(page, pane(snapshot, 3).contentRect);
  await startDrag(page, label, destination);
  await expect.poll(async () => (await state(page)).centerGuides.length).toBeGreaterThan(0);
  const guides = (await state(page)).centerGuides;
  const guide = guides.sort((a, b) => a.rect[0] - b.rect[0])[0];
  const target = await point(page, guide.rect);
  await page.mouse.move(target.x, target.y);
  await presentedPointer(page, target, true);
  await page.mouse.up();
  await presentedPointer(page, target, false);
  await expect.poll(async () => pane(await state(page), 3).group).toEqual(expected);
  await expect.poll(async () => (await state(page)).activeGesture).toBe(false);
  await expect.poll(async () => {
    const snapshot = await state(page);
    const tab = snapshot.tabs.find(tab => tab.label === label);
    const bounds = pane(snapshot, 3).contentRect;
    return tab && tab.rect[0] >= bounds[0] && tab.rect[2] <= bounds[2];
  }).toBe(true);
}

test('homepage and demo resolve under a project path, including narrow screens', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto('./');
  await expect(page.getByRole('heading', { level: 1 })).toContainText('Docking layouts');
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
  await page.getByRole('link', { name: 'Try the egui demo' }).click();
  await expect(page.locator('#demo-status')).toHaveAttribute('data-state', 'ready');
  await expect(canvas(page)).not.toHaveAttribute('data-dockspace-state');
  await expect(page.getByRole('button', { name: 'Help' })).toBeVisible();
  await expect(page.locator('.demo-help')).toBeHidden();
  await page.getByRole('link', { name: 'Back to Dockspace home' }).click();
  await expect(page).toHaveURL(/\/site\/$/);
  expect(errors).toEqual([]);
});

test('the narrow help drawer is keyboard accessible and the canvas uses comfortable tabs', async ({ page }) => {
  await open(page);
  const toggle = page.getByRole('button', { name: 'Help' });
  const drawer = page.locator('.demo-help');
  await expect(toggle).toBeHidden();
  await expect(drawer).toBeVisible();
  expect((await state(page)).paneOverflowPolicy).toBe('Clip');

  await page.setViewportSize({ width: 767, height: 844 });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(drawer).toBeHidden();
  await expect.poll(async () => (await state(page)).paneOverflowPolicy).toBe('Compress');
  await expect.poll(async () => {
    const editor = (await state(page)).tabs.find(tab => tab.label === 'Editor');
    return editor ? editor.rect[3] - editor.rect[1] : 0;
  }).toBeGreaterThanOrEqual(36);

  const canvasBounds = await canvas(page).boundingBox();
  await toggle.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(drawer).toBeVisible();
  await expect(drawer).toContainText('press and hold a tab');
  expect(await canvas(page).boundingBox()).toEqual(canvasBounds);
  await drawer.getByRole('link', { name: 'View source' }).press('Escape');
  await expect(drawer).toBeHidden();
  await expect(toggle).toBeFocused();

  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.label === 'Motion settings')).toBe(true);
  expect((await state(page)).controls.some(node => node.role === 'Slider')).toBe(false);
  await clickControl(page, 'Motion settings');
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'Slider')).toBe(true);

  await page.setViewportSize({ width: 768, height: 844 });
  await expect(toggle).toBeHidden();
  await expect(drawer).toBeVisible();
  await expect.poll(async () => (await state(page)).paneOverflowPolicy).toBe('Clip');
  expect((await state(page)).tabPreset).toBe('Rounded');
});

test('fullscreen targets the stage and keeps an exit control beside the canvas', async ({ page }) => {
  await open(page);
  const stage = page.locator('.demo-stage');
  const enter = page.getByRole('button', { name: 'Fullscreen', exact: true });
  const exit = stage.getByRole('button', { name: 'Exit fullscreen' });
  await expect(exit).toBeHidden();
  await enter.click();
  await expect.poll(() => page.evaluate(() => document.fullscreenElement?.id)).toBe('demo-stage');
  await expect(exit).toBeVisible();
  await expect(stage.locator('#demo-status')).toHaveAttribute('data-state', 'ready');
  await expect(canvas(page)).toBeFocused();
  const canvasBounds = await canvas(page).boundingBox();
  const exitBounds = await exit.boundingBox();
  expect(exitBounds.y).toBeGreaterThanOrEqual(canvasBounds.y + canvasBounds.height);

  await exit.click();
  await expect.poll(() => page.evaluate(() => document.fullscreenElement === null)).toBe(true);
  await expect(exit).toBeHidden();
  await expect(enter).toBeFocused();
});

test('real input merges tabs, retires a floating group, resizes, edits and scrolls', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  // Exercise fallback even on a machine whose browser exposes a WebGPU adapter.
  await page.addInitScript(() => Object.defineProperty(navigator, 'gpu', { value: undefined }));
  await open(page);
  const original = await state(page);
  await mergeLeft(page, 'Preview', [3, 2]);
  await mergeLeft(page, 'Inspector', [3, 2, 4]);
  await expect.poll(async () => (await state(page)).panes.every(pane => pane.root === 1)).toBe(true);
  expect((await state(page)).panes.map(pane => pane.item)).toEqual(original.panes.map(pane => pane.item));
  expect((await state(page)).editorText).toBe(original.editorText);

  const splitter = (await state(page)).splitters.find(node =>
    node.label === 'Resize panes' && node.rect[2] - node.rect[0] < 20 && node.rect[1] < 100);
  const divider = await point(page, splitter.rect);
  await page.mouse.move(divider.x, divider.y);
  await page.mouse.down();
  await page.mouse.move(divider.x + 65, divider.y, { steps: 10 });
  await presentedPointer(page, { x: divider.x + 65, y: divider.y }, true);
  await page.mouse.up();
  await presentedPointer(page, { x: divider.x + 65, y: divider.y }, false);
  await expect.poll(async () => (await state(page)).splitters.some(node =>
    node.label === 'Resize panes' && node.rect[0] > splitter.rect[0] + 40 && node.rect[1] < 100)).toBe(true);

  let snapshot = await state(page);
  const editor = await point(page, snapshot.editorRect);
  await page.mouse.click(editor.x, editor.y);
  await presentedPointer(page, editor, false);
  await expect.poll(async () => (await state(page)).editorFocused).toBe(true);
  await page.keyboard.press('ControlOrMeta+End');
  await page.keyboard.type('// browserinput');
  await expect.poll(async () => (await state(page)).editorText).toContain('// browserinput');
  snapshot = await state(page);
  const console = await point(page, snapshot.consoleRect);
  await page.mouse.move(console.x, console.y);
  await page.mouse.wheel(0, 450);
  await expect.poll(async () => (await state(page)).consoleOffset).toBeGreaterThan(0);
  expect((await state(page)).version).toBe(snapshot.version);
  const edited = (await state(page)).editorText;
  await clickControl(page, 'Close Editor');
  await expect.poll(async () => pane(await state(page), 1)).toBeUndefined();
  await clickControl(page, 'Restore layout');
  await expect.poll(async () => (await state(page)).panes.length).toBe(8);
  expect((await state(page)).editorText).toBe(edited);
  expect(errors).toEqual([]);
});

test('wheel browses an overflowing tab group without selecting another pane', async ({ page }) => {
  await open(page);
  await mergeLeft(page, 'Preview', [3, 2]);
  await mergeLeft(page, 'Inspector', [3, 2, 4]);
  await page.setViewportSize({ width: 800, height: 800 });
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.label === 'List tabs' && node.rect[0] < 250)).toBe(true);
  const overVisibleTab = async () => {
    const tab = (await state(page)).tabs
      .filter(tab => ['Outline', 'Preview', 'Inspector'].includes(tab.label))
      .sort((a, b) => (b.rect[2] - b.rect[0]) - (a.rect[2] - a.rect[0]))[0];
    expect(tab).toBeTruthy();
    const pointer = await point(page, tab.rect);
    await page.mouse.move(pointer.x, pointer.y);
    await presentedPointer(page, pointer, false);
  };
  await overVisibleTab();
  const before = await state(page);
  const positions = snapshot => snapshot.tabs
    .filter(tab => ['Outline', 'Preview', 'Inspector'].includes(tab.label))
    .map(tab => [tab.label, tab.rect[0], tab.rect[2]]);
  const original = positions(before);
  // Browse toward the beginning, then the end. Selection can initially be at
  // either endpoint after the structural transition finishes.
  await page.mouse.wheel(-240, 0);
  await expect.poll(async () => JSON.stringify(positions(await state(page))))
    .not.toBe(JSON.stringify(original));
  await expect.poll(async () => {
    const tabs = positions(await state(page)).map(tab => tab[0]);
    return tabs.includes('Outline') && !tabs.includes('Inspector');
  }).toBe(true);
  expect(pane(await state(page), 3).selected).toBe(pane(before, 3).selected);
  // The visible tab under the pointer can change while scrolling and reflowing.
  // Resolve its current hit bounds before reversing the wheel direction.
  await overVisibleTab();
  const beginning = positions(await state(page));
  await page.mouse.wheel(240, 0);
  await expect.poll(async () => JSON.stringify(positions(await state(page))))
    .not.toBe(JSON.stringify(beginning));
  await expect.poll(async () => {
    const tabs = positions(await state(page)).map(tab => tab[0]);
    return tabs.includes('Inspector') && !tabs.includes('Outline');
  }).toBe(true);
  expect(pane(await state(page), 3).selected).toBe(pane(before, 3).selected);
  expect((await state(page)).activeGesture).toBe(false);
});

test('blur cancels a held drag, and fresh input can float and dock again', async ({ page }) => {
  await open(page);
  const destination = await point(page, [100, 300, 200, 400]);
  await startDrag(page, 'Preview', destination);
  await page.locator('#demo-fullscreen').focus();
  await expect.poll(async () => (await state(page)).activeGesture).toBe(false);
  const cancelled = await state(page);
  await page.mouse.move(destination.x + 50, destination.y + 50);
  await page.mouse.up();
  await expect.poll(async () => (await state(page)).frames).toBeGreaterThan(cancelled.frames);
  expect(topology(await state(page))).toEqual(topology(cancelled));
  await mergeLeft(page, 'Preview', [3, 2]);

  const floatingTarget = await point(page, [650, 320, 750, 420]);
  await page.keyboard.down('Shift');
  await startDrag(page, 'Preview', floatingTarget);
  await page.mouse.up();
  await presentedPointer(page, floatingTarget, false);
  await page.keyboard.up('Shift');
  await expect.poll(async () => pane(await state(page), 2).root).not.toBe(1);
  await mergeLeft(page, 'Preview', [3, 2]);
});

test('blur cancels a held menu command and permits a fresh menu click', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await open(page);
  const initial = await state(page);
  const titles = snapshot => snapshot.controls
    .filter(node => node.role === 'TitleBar').map(node => node.label).sort();
  await clickControl(page, 'Layout actions');
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'MenuItem' && node.label === 'Float Layout')).toBe(true);
  const command = (await state(page)).controls.find(node =>
    node.role === 'MenuItem' && node.label === 'Float Layout');
  const position = await point(page, command.rect);
  await page.mouse.move(position.x, position.y);
  await page.mouse.down();
  await presentedPointer(page, position, true);
  await page.locator('#demo-fullscreen').focus();
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'MenuItem')).toBe(false);
  const blurred = await state(page);
  await page.mouse.up();
  await expect.poll(async () => (await state(page)).frames).toBeGreaterThan(blurred.frames);
  expect(topology(await state(page))).toEqual(topology(initial));
  expect(titles(await state(page))).toEqual(titles(initial));

  await clickControl(page, 'Layout actions');
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'MenuItem' && node.label === 'Float Layout')).toBe(true);
  await clickControl(page, 'Float Layout');
  await expect.poll(async () => titles(await state(page))).toEqual([...titles(initial), 'Split'].sort());
  expect(topology(await state(page))).toEqual(topology(initial));
  expect(errors).toEqual([]);
});

test('browser touch cancellation discards a two-contact drag and allows a fresh dock', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const session = await page.context().newCDPSession(page);
  await session.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 2 });
  const dispatch = (type, ...touchPoints) => session.send('Input.dispatchTouchEvent', { type, touchPoints });
  await open(page);
  const initial = await state(page);

  const dragToOutline = async id => {
    const snapshot = await state(page);
    const source = await point(page, snapshot.tabs.find(tab => tab.label === 'Preview').rect);
    const destination = await point(page, pane(snapshot, 3).contentRect);
    await dispatch('touchStart', { ...source, id });
    await presentedPointer(page, source, true);
    await expect.poll(async () => (await state(page)).touchArms).toBe(snapshot.touchArms + 1);
    await dispatch('touchMove', { ...destination, id });
    await presentedPointer(page, destination, true);
    await expect.poll(async () => (await state(page)).activeGesture).toBe(true);
    await expect.poll(async () => (await state(page)).centerGuides.length).toBeGreaterThan(0);
    const guide = (await state(page)).centerGuides.sort((a, b) => a.rect[0] - b.rect[0])[0];
    const target = await point(page, guide.rect);
    await dispatch('touchMove', { ...target, id });
    await presentedPointer(page, target, true);
    await expect.poll(async () => (await state(page)).dropTargetItem).toBe(3);
    return { ...target, id };
  };

  const primary = await dragToOutline(1);
  const secondary = await point(page, pane(initial, 5).contentRect);
  await dispatch('touchStart', primary, { ...secondary, id: 2 });
  await expect.poll(async () => (await state(page)).touchStarts).toBe(initial.touchStarts + 2);
  await presentedPointer(page, primary, true);
  expect((await state(page)).activeGesture).toBe(true);
  expect((await state(page)).dropTargetItem).toBe(3);
  await dispatch('touchCancel');
  await expect.poll(async () => {
    const snapshot = await state(page);
    return [snapshot.input.touching, snapshot.activeGesture, snapshot.centerGuides.length, snapshot.dropTargetItem];
  }).toEqual([false, false, 0, null]);
  const cancelled = await state(page);
  expect(cancelled.version).toBe(initial.version);
  expect(topology(cancelled)).toEqual(topology(initial));

  await dragToOutline(3);
  await dispatch('touchEnd');
  await expect.poll(async () => pane(await state(page), 3).group).toEqual([3, 2]);
  await expect.poll(async () => {
    const snapshot = await state(page);
    return snapshot.input.touching || snapshot.activeGesture;
  }).toBe(false);
  const docked = await state(page);
  expect(docked.touchStarts).toBe(initial.touchStarts + 3);
  expect(docked.version).not.toBe(cancelled.version);
  expect(pane(docked, 2).group).toEqual([3, 2]);
  expect(docked.panes.map(pane => pane.item)).toEqual(initial.panes.map(pane => pane.item));
  await expect(page.locator('#demo-status')).toHaveAttribute('data-state', 'ready');
  expect(errors).toEqual([]);
});

test('a touch long press offers Float for the pressed tab only', async ({ page }) => {
  const session = await page.context().newCDPSession(page);
  await session.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 2 });
  const dispatch = (type, ...touchPoints) => session.send('Input.dispatchTouchEvent', { type, touchPoints });
  await open(page);
  const initial = await state(page);
  const source = await point(page, initial.tabs.find(tab => tab.label === 'Preview').rect);
  await dispatch('touchStart', { ...source, id: 1 });
  await expect.poll(async () => (await state(page)).touchArms).toBe(initial.touchArms + 1);
  await dispatch('touchEnd');
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'MenuItem' && node.label === 'Float')).toBe(true);

  const row = (await state(page)).controls.find(node => node.role === 'MenuItem' && node.label === 'Float');
  const target = await point(page, row.rect);
  await Promise.all([
    dispatch('touchStart', { ...target, id: 2 }),
    dispatch('touchEnd'),
  ]);
  await expect.poll(async () => pane(await state(page), 2).root).not.toBe(pane(initial, 2).root);
  const floated = await state(page);
  expect(pane(floated, 2).group).toEqual([2]);
  for (const item of [1, 3, 4, 5, 6, 7, 8]) {
    expect(pane(floated, item).root).toBe(pane(initial, item).root);
  }
});

test('a menu-floated layout moves over blank canvas and docks through an explicit guide', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await open(page);
  const initial = await state(page);
  const original = topology(initial);
  const titleLabels = snapshot => snapshot.controls
    .filter(node => node.role === 'TitleBar').map(node => node.label).sort();
  const originalTitles = titleLabels(initial);
  expect(originalTitles).toEqual(['Inspector']);
  expect(initial.panes.filter(pane => pane.root === 1).map(pane => pane.item))
    .toEqual([1, 2, 3, 5, 6, 7, 8]);
  // The unnamed split root owns its label; Outline remains one descendant tab.
  const layoutTitles = snapshot => snapshot.controls
    .filter(node => node.role === 'TitleBar' && node.label === 'Split');
  await clickControl(page, 'Layout actions');
  await expect.poll(async () => (await state(page)).controls.some(node => node.label === 'Float Layout')).toBe(true);
  await clickControl(page, 'Float Layout');
  await expect.poll(async () => layoutTitles(await state(page)).length).toBe(1);
  const floated = await state(page);
  expect(titleLabels(floated)).toEqual([...originalTitles, 'Split'].sort());
  expect(topology(floated), 'floating the complete root retains all groups, selections and item ownership')
    .toEqual(original);

  const blank = await point(page, [150, 500, 150, 500]);
  const dragWindow = async () => {
    const titles = layoutTitles(await state(page));
    expect(titles, 'drag the complete split layout, leaving the Inspector window alone').toHaveLength(1);
    const source = await point(page, titles[0].rect);
    await page.mouse.move(source.x, source.y);
    await presentedPointer(page, source, false);
    await page.mouse.down();
    await presentedPointer(page, source, true);
    await page.mouse.move(blank.x, blank.y, { steps: 12 });
    await presentedPointer(page, blank, true);
    await expect.poll(async () => (await state(page)).activeGesture).toBe(true);
    await expect.poll(async () => (await state(page)).centerGuides.length).toBe(1);
  };

  await dragWindow();
  await page.mouse.up();
  await presentedPointer(page, blank, false);
  await expect.poll(async () => (await state(page)).activeGesture).toBe(false);
  expect(layoutTitles(await state(page)), 'blank canvas keeps the complete layout floating').toHaveLength(1);
  expect(titleLabels(await state(page))).toEqual([...originalTitles, 'Split'].sort());
  expect(topology(await state(page))).toEqual(original);

  await dragWindow();
  const guide = await point(page, (await state(page)).centerGuides[0].rect);
  await page.mouse.move(guide.x, guide.y, { steps: 12 });
  await presentedPointer(page, guide, true);
  await page.mouse.up();
  await presentedPointer(page, guide, false);
  await expect.poll(async () => (await state(page)).activeGesture).toBe(false);
  await expect.poll(async () => layoutTitles(await state(page)).length).toBe(0);
  expect(titleLabels(await state(page))).toEqual(originalTitles);
  expect(topology(await state(page))).toEqual(original);
  expect(errors).toEqual([]);
});

test('group actions float and close exactly their tabs while sibling groups remain', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await open(page);
  const original = await state(page);
  const editorGroupControl = snapshot => {
    const tab = snapshot.tabs.find(tab => tab.label === 'Editor');
    if (!tab) return undefined;
    const middle = (tab.rect[1] + tab.rect[3]) / 2;
    return snapshot.controls.filter(node => node.label === 'Tab group actions'
      && node.rect[0] >= tab.rect[2]
      && node.rect[1] <= middle && node.rect[3] > middle)
      .sort((a, b) => a.rect[0] - b.rect[0])[0];
  };
  const openEditorGroup = async () => {
    await expect.poll(async () => Boolean(editorGroupControl(await state(page)))).toBe(true);
    const control = editorGroupControl(await state(page));
    const position = await point(page, control.rect);
    await page.mouse.click(position.x, position.y);
    await expect.poll(async () => (await state(page)).controls.some(node =>
      node.label === 'Float Tab Group')).toBe(true);
  };
  await openEditorGroup();
  expect((await state(page)).controls.some(node =>
    node.label === 'Move Tab Group to New Window')).toBe(false);
  await clickControl(page, 'Float Tab Group');
  await expect.poll(async () => pane(await state(page), 1).root).not.toBe(1);
  let snapshot = await state(page);
  expect(pane(snapshot, 1).group).toEqual([1, 2]);
  expect(pane(snapshot, 2).root).toBe(pane(snapshot, 1).root);
  for (const item of [3, 4, 5, 6, 7, 8]) {
    expect(pane(snapshot, item).root).toBe(pane(original, item).root);
    expect(pane(snapshot, item).group).toEqual(pane(original, item).group);
  }
  await openEditorGroup();
  await clickControl(page, 'Close Tab Group');
  await expect.poll(async () => (await state(page)).panes.length).toBe(6);
  snapshot = await state(page);
  expect(pane(snapshot, 1)).toBeUndefined();
  expect(pane(snapshot, 2)).toBeUndefined();
  for (const item of [3, 4, 5, 6, 7, 8]) {
    expect(pane(snapshot, item).root).toBe(pane(original, item).root);
  }
  expect(snapshot.activeGesture).toBe(false);
  expect(errors).toEqual([]);
});

test('motion produces intermediate pane geometry, accepts tuning and settles to idle', async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    const element = document.querySelector('#dockspace-canvas');
    window.presentedSamples = [];
    new MutationObserver(() => window.presentedSamples.push(JSON.parse(element.dataset.dockspaceState)))
      .observe(element, { attributes: true, attributeFilter: ['data-dockspace-state'] });
  });
  await clickControl(page, 'Close Outline');
  await expect.poll(async () => (await state(page)).panes.length).toBe(7);
  await expect.poll(async () => pane(await state(page), 1).contentRect[0]).toBeLessThan(30);
  const positions = await page.evaluate(() => window.presentedSamples
    .map(sample => sample.panes.find(pane => pane.item === 1)?.contentRect?.[0])
    .filter(value => value > 30 && value < 350));
  expect(positions.length).toBeGreaterThan(0);

  await clickControl(page, 'Spring');
  await expect.poll(async () => (await state(page)).motion.settings).toContain('CriticalSpring');
  await clickControl(page, 'Tween');
  await expect.poll(async () => (await state(page)).motion.settings).toContain('layout: Tween');
  const slider = (await state(page)).controls.find(node => node.role === 'Slider');
  const thumb = await point(page, [
    slider.rect[0] + (slider.rect[2] - slider.rect[0]) * 2 / 3, slider.rect[1],
    slider.rect[0] + (slider.rect[2] - slider.rect[0]) * 2 / 3, slider.rect[3],
  ]);
  const maximum = await point(page, [slider.rect[2] - 1, slider.rect[1], slider.rect[2] - 1, slider.rect[3]]);
  await page.mouse.move(thumb.x, thumb.y);
  await page.mouse.down();
  await page.mouse.move(maximum.x, maximum.y, { steps: 6 });
  await page.mouse.up();
  await expect.poll(async () => (await state(page)).motion.settings).toContain('duration: 300ms');
  const combo = (await state(page)).controls.find(node => node.role === 'ComboBox' && node.text === 'EaseInOut');
  const curveMenu = await point(page, combo.rect);
  await page.mouse.click(curveMenu.x, curveMenu.y);
  await expect.poll(async () => (await state(page)).controls.some(node => node.label === 'Ease out')).toBe(true);
  await clickControl(page, 'Ease out');
  await expect.poll(async () => (await state(page)).motion.settings).toContain('curve: EaseOut');
  await clickControl(page, 'Motion');
  await expect.poll(async () => (await state(page)).motion.settings).toContain('mode: Off');
  await clickControl(page, 'Close Console');
  await expect.poll(async () => pane(await state(page), 5)).toBeUndefined();
  await page.evaluate(() => { window.presentedSamples = []; });
  await clickControl(page, 'Close History');
  await expect.poll(async () => pane(await state(page), 7).contentRect[0]).toBeLessThan(30);
  const disabledPositions = await page.evaluate(() => window.presentedSamples
    .map(sample => sample.panes.find(pane => pane.item === 7)?.contentRect?.[0])
    .filter(value => value > 30 && value < 900));
  expect(disabledPositions).toEqual([]);
  await page.mouse.move(10, 980);
  await expect.poll(async () => (await state(page)).input.pointer).toBeNull();
  // Slow renderers may still settle accepted outputs after pointer departure.
  // Require a full quiet second within a bounded deadline, without assuming
  // that a fixed startup delay has already drained those outputs.
  await expect.poll(async () => {
    const settled = (await state(page)).frames;
    await page.waitForTimeout(1000);
    return (await state(page)).frames - settled;
  }, { timeout: 10_000, intervals: [100] }).toBe(0);
});

test('tab presets switch live, follow themes and retain custom tabs and docking', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await open(page);
  const original = await state(page);
  for (const [label, preset] of [['Dockspace', 'Dockspace'], ['egui_tiles', 'EguiTiles'], ['Rounded', 'Rounded']]) {
    expect((await state(page)).tabPreset).not.toBe(preset);
    const combo = (await state(page)).controls.find(node => node.role === 'ComboBox'
      && ['Dockspace', 'Rounded', 'egui_tiles'].includes(node.text));
    expect(combo, 'presented tab-style selector').toBeTruthy();
    const position = await point(page, combo.rect);
    await page.mouse.click(position.x, position.y);
    await expect.poll(async () => (await state(page)).controls.some(node => node.label === label)).toBe(true);
    await clickControl(page, label);
    await expect.poll(async () => (await state(page)).tabPreset).toBe(preset);
    await clickControl(page, 'Dark');
    await expect.poll(async () => (await state(page)).darkMode).toBe(true);
    await expect(page.locator('body')).toHaveAttribute('data-theme', 'dark');
    await expect(page.locator('.demo-stage')).toHaveCSS('background-color', 'rgb(27, 27, 27)');
    await clickControl(page, 'Light');
    await expect.poll(async () => (await state(page)).darkMode).toBe(false);
    await expect(page.locator('body')).toHaveAttribute('data-theme', 'light');
    await expect(page.locator('.demo-stage')).toHaveCSS('background-color', 'rgb(248, 248, 248)');
    await expect.poll(async () => (await state(page)).tabs.length).toBe(8);
    expect(topology(await state(page))).toEqual(topology(original));
  }
  const beforeCustom = (await state(page)).tabs.find(tab => tab.label === 'Preview').rect;
  await clickControl(page, 'Custom tabs');
  await expect.poll(async () => {
    const rect = (await state(page)).tabs.find(tab => tab.label === 'Preview').rect;
    return rect[2] - rect[0];
  }).toBeGreaterThan(beforeCustom[2] - beforeCustom[0] + 10);
  const beforeMenu = await state(page);
  const preview = await point(page, beforeMenu.tabs.find(tab => tab.label === 'Preview').rect);
  await page.mouse.click(preview.x, preview.y, { button: 'right' });
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'MenuItem' && node.label === 'Cycle tab accent')).toBe(true);
  await clickControl(page, 'Cycle tab accent');
  await expect.poll(async () => (await state(page)).tabAccent).toBe(beforeMenu.tabAccent + 1);
  expect((await state(page)).version).toBe(beforeMenu.version);
  await clickControl(page, 'Tab group actions');
  await expect.poll(async () => {
    const entries = (await state(page)).controls.filter(node => node.role === 'MenuItem');
    return entries.some(node => node.label === 'Close Tab Group')
      && entries.some(node => node.label === 'Cycle tab accent');
  }).toBe(true);
  await page.keyboard.press('Escape');
  await expect.poll(async () => (await state(page)).controls.some(node =>
    node.role === 'MenuItem' && node.label === 'Cycle tab accent')).toBe(false);
  await mergeLeft(page, 'Preview', [3, 2]);
  expect((await state(page)).editorText).toBe(original.editorText);
  expect(errors).toEqual([]);
});

test('reduced motion follows system changes and preserves a manual toolbar choice', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await open(page);
  expect((await state(page)).motion.preference).toBe('Reduced');
  await clickControl(page, 'Reduce motion');
  await expect.poll(async () => (await state(page)).motion.preference).toBe('Unknown');
  await page.setViewportSize({ width: 1380, height: 920 });
  await expect.poll(async () => (await state(page)).pixelsPerPoint).toBe(1);
  expect((await state(page)).motion.preference).toBe('Unknown');
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await expect.poll(async () => (await state(page)).motion.preference).toBe('Full');
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expect.poll(async () => (await state(page)).motion.preference).toBe('Reduced');
});

test('initialization failures leave a readable error', async ({ page }) => {
  await page.route('**/egui_web_demo_bg.wasm', route => route.abort('failed'));
  await page.goto('demo/egui/');
  await expect(page.locator('#demo-status')).toHaveAttribute('data-state', 'error');
  await expect(page.locator('#demo-status')).toContainText('could not start');
});

test('native device scale two uses the real backing size for docking', async ({ playwright, baseURL }) => {
  const browser = await playwright.chromium.launch({
    channel: 'chromium',
    args: ['--enable-unsafe-swiftshader', '--use-angle=swiftshader', '--force-device-scale-factor=2', '--window-size=1440,1000'],
  });
  try {
    // Do not override DPR through CDP: it can disagree with devicePixelContentBoxSize.
    const page = await browser.newPage({ viewport: null, baseURL });
    await open(page, { renderer: 'webgl' });
    const backing = await canvas(page).evaluate(element => ({
      width: element.width, logicalWidth: element.clientWidth, dpr: devicePixelRatio,
    }));
    expect(backing.dpr).toBe(2);
    expect(backing.width).toBe(backing.logicalWidth * 2);
    expect((await state(page)).pixelsPerPoint).toBe(2);
    await mergeLeft(page, 'Preview', [3, 2]);
    await expect(page.locator('#demo-status')).toHaveAttribute('data-state', 'ready');
  } finally {
    await browser.close();
  }
});
