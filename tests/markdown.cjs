// Run with node --test tests/markdown.cjs using Playwright and the installed Edge.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { chromium } = require('playwright');

const read = (file) => readFileSync(join(__dirname, '../assets/ui', file), 'utf8');
const parts = { style: [], script: [] };
for (const line of read('manifest.txt').split(/\r?\n/)) {
  if (!line || line.startsWith('#')) continue;
  const [kind, file] = line.split(' ');
  parts[kind].push(read(file));
}
const html = read('index.html')
  .replace('<!--STYLES-->', () => '<style>' + parts.style.join('\n') + '</style>')
  .replace('/*SCRIPTS*/', () => parts.script.join('\n'));

async function offlinePage(t) {
  const browser = await chromium.launch({ channel: 'msedge' });
  t.after(() => browser.close());
  const page = await browser.newPage({ offline: true, reducedMotion: 'reduce', viewport: { width: 1060, height: 720 } });
  page.setDefaultTimeout(4000);
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('request', (req) => errors.push(req.url()));
  await page.evaluate(() => {
    window.sent = [];
    window.ipc = { postMessage: (json) => window.sent.push(JSON.parse(json)) };
  });
  await page.setContent(html);
  return { page, errors };
}

test('task and schedule Markdown in the offline desktop bundle', async (t) => {
  const { page, errors } = await offlinePage(t);
  const section = '<!-- ai-precheck:start -->\n### 预研\n- **结论**：待核查\n  - 读取 `demo`\n<!-- ai-precheck:end -->';
  const original = '人工正文\n第二行\n\n' + section + '\n\n尾注\n';
  await page.evaluate(async (description) => {
    const task = { id: 't1', title: '合成事项', description, number: 1, status: '待处理', updated: 15, tags: [] };
    state = { tasks: [task], schedules: [], config: { work_start: '08:00' }, tag_state: { groups: [] }, handling: [] };
    selected = task.id;
    document.querySelector('#view').innerHTML = '<div class="detail" id="task-detail"></div>';
    await renderDetail({ animate: false });
  }, original);
  const reader = page.locator('.task-description .md-body');
  assert.equal(await reader.locator('br').count(), 1);
  assert.equal(await reader.locator('h3').textContent(), '预研');
  assert.equal(await reader.locator('li strong').textContent(), '结论');
  assert.equal(await reader.locator('li li code').textContent(), 'demo');
  assert.doesNotMatch(await reader.innerText(), /precheck/);
  assert.equal(await page.locator('.ProseMirror').count(), 0);
  const tools = (name) => page.locator('task-markdown [data-md="' + name + '"]');
  const editor = page.locator('task-markdown .ProseMirror');
  const source = page.locator('task-markdown textarea');
  const description = () => page.evaluate(() => readTaskForm().description);
  await page.locator('#task-detail [data-action="edit"]').click();
  await page.locator('#f-title').fill('只改标题');
  assert.equal(await description(), original);
  assert.equal(await editor.locator('.md-section').getAttribute('contenteditable'), 'false');
  assert.equal(await editor.locator('.md-section').isVisible(), false);
  await tools('source').click();
  assert.equal(await source.inputValue(), original);
  await tools('source').click();
  assert.equal(await description(), original);
  await editor.focus();
  await page.keyboard.press('Control+Home');
  await page.keyboard.press('Shift+End');
  await tools('strong').click();
  assert.match(await description(), /^\*\*人工正文\*\*/);
  assert.ok((await description()).includes(section));
  await tools('undo').click();
  assert.equal(await description(), original);
  await tools('redo').click();
  await tools('source').click();
  const draft = (await source.inputValue()).replace('尾注', '> 补充说明');
  await source.fill(draft);
  await tools('source').click();
  assert.equal(await editor.locator('blockquote').innerText(), '补充说明');
  assert.equal(await editor.locator('.md-section').isVisible(), false);
  assert.equal(await description(), draft);
  await page.locator('#dialog [data-action="save-task"]').click();
  assert.equal(await page.evaluate(() => sent.at(-1).params.task.description), draft);
  await page.evaluate(() => {
    const req = sent.at(-1);
    window.receive({ id: req.id, ok: false, error: '版本冲突' });
  });
  await page.locator('#modal-error').getByText('版本冲突').waitFor();
  assert.equal(await description(), draft);
  await page.locator('#dialog [data-action="close"]').click();
  assert.equal(await editor.count(), 0);
  await page.evaluate((original) => formModal({ ...blankTask(), description: original }), original.replaceAll('\n', '\r\n'));
  assert.equal(await description(), original.replaceAll('\n', '\r\n'));
  await page.evaluate((description) => formModal({ ...blankTask(), description }), section.replaceAll('ai-precheck', 'review'));
  assert.equal(await editor.locator('.md-section').isVisible(), true);
  await page.evaluate(() => formModal(blankTask()));
  await editor.focus();
  await page.keyboard.insertText('示例');
  await page.keyboard.press('Control+a');
  await page.keyboard.press('Control+k');
  await page.locator('.md-link input').fill('https://example.invalid/item');
  await tools('apply').click();
  assert.equal(await description(), '[示例](https://example.invalid/item)');
  await page.evaluate(() => scheduleForm());
  await editor.focus();
  await page.keyboard.type('- ');
  await page.keyboard.insertText('值班事项');
  assert.equal(await editor.locator('li').innerText(), '值班事项');
  await page.locator('#s-kind').selectOption('report');
  await page.locator('#s-kind').selectOption('task');
  assert.match(await page.evaluate(() => readScheduleForm().description), /^\* 值班事项/);
  await page.evaluate(() => scheduleForm({ title: '报表', description: '', frequency: 'daily', time: '09:00', report_period: '1:day' }));
  assert.equal(await editor.count(), 0);
  await page.locator('#s-kind').selectOption('task');
  await editor.focus();
  await editor.evaluate((el) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData('text/plain', '## 标题\n\n1. **项目**\n2. 下一步');
    el.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
  });
  assert.equal(await editor.locator('h2').innerText(), '标题');
  assert.equal(await editor.locator('ol li').count(), 2);
  const untrusted = '<img src=x onerror=alert(1)>\n\n[非法](javascript:alert(1)) ![图片](https://example.invalid/x)\n\n[链接](https://example.invalid/item)';
  await page.evaluate(async (description) => {
    closeModal();
    state.tasks[0].description = description;
    await renderDetail({ animate: false });
  }, untrusted);
  assert.equal(await reader.locator('img,script,iframe,[onerror]').count(), 0);
  assert.equal(await reader.locator('a').count(), 1);
  await reader.locator('a').click();
  assert.deepEqual(await page.evaluate(() => sent.at(-1).params), { url: 'https://example.invalid/item' });
  const code = await page.evaluate((text) => taskMarkdown('```\n' + text + '\n```'), section);
  assert.match(code, /&lt;!-- ai-precheck:start --&gt;/);
  assert.doesNotMatch(code, /AI预研/);
  assert.equal(await page.locator('.md-precheck-title').count(), 0);
  await page.evaluate(async (html) => {
    state.tasks[0].description = '事项正文';
    state.tasks[0].ai_precheck = '**结论**：待核查\n\n' + html;
    await renderDetail({ animate: false });
  }, untrusted);
  const precheck = page.locator('.task-description .md-precheck');
  assert.deepEqual(await precheck.locator('h3').allTextContents(), ['AI预研']);
  assert.equal(await precheck.locator('strong').innerText(), '结论');
  assert.equal(await precheck.locator('img,script,iframe,[onerror]').count(), 0);
  assert.equal(await page.evaluate(() => taskSearchMatches(state.tasks[0], '待核查')), true);
  await page.locator('#task-detail [data-action="edit"]').click();
  assert.equal(await page.locator('#dialog .md-precheck').count(), 0);
  assert.equal(await page.evaluate(() => 'ai_precheck' in readTaskForm()), false);
  await tools('source').click();
  assert.equal(await source.inputValue(), '事项正文');
  await page.evaluate(async () => {
    closeModal();
    state.tasks[0].description = '';
    await renderDetail({ animate: false });
  });
  assert.equal(await precheck.locator('strong').innerText(), '结论');
  assert.deepEqual(errors, []);
});

test('resident setup, prompt copy and active state share the offline agent picker', async (t) => {
  const { page, errors } = await offlinePage(t);
  await page.evaluate(() => {
    state = { tasks: [], config: { work_start: '08:00' }, updates: { status: 'idle' } };
    window.daily = null;
    window.auto = null;
    window.clients = [];
    window.copied = [];
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text) => copied.push(text) } });
    window.ipc.postMessage = (json) => {
      const req = JSON.parse(json);
      sent.push(req);
      if (req.method === 'precheck_auto') window.auto = req.params.auto;
      const results = {
        precheck_auto: null,
        precheck_prepare: { daily, options: window.savedOptions, auto:window.auto, connections: clients, picks:[], schedules: [{ id: 'a', title: '例行检查' }] },
        handling_projects: [{ id: 'p', name: '示例项目', cwd: 'D:/sample' }],
        precheck_prompt: '完整说明',
        precheck_start: null,
      };
      if (req.method in results) window.receive({ id: req.id, ok: true, data: results[req.method] });
    };
    $('#top-actions').innerHTML = '<button data-handle="precheck"><span id="precheck-label">常驻预研</span></button>';
  });
  const entry = page.locator('#top-actions [data-handle="precheck"]');
  await entry.click();
  await page.locator('[data-op="prompt"]').click();
  assert.deepEqual(await page.evaluate(() => copied), ['完整说明']);
  assert.equal(await page.locator('#precheck-start').isVisible(), false);
  assert.equal(await page.locator('[data-precheck-focus]:checked').count(), 3);
  await page.evaluate(() => {
    window.clients = [{ id: 'oc', driver: 'opencode', name: 'OpenCode',
      models: [{model:'demo/a',displayName:'示例A',supportedReasoningEfforts:[{ reasoningEffort:'ultra' }]}] },
      { id: 'ds', driver: 'dsh', name: 'DSH', models:[] }];
    closeModal();
  });
  await entry.click();
  await page.locator('#precheck-start:enabled').waitFor();
  assert.equal(await page.locator('#handling-project').getAttribute('title'), 'D:/sample');
  assert.equal(await page.locator('#dialog .subtitle').count(), 0);
  assert.equal(await page.locator('#precheck-daily').isChecked(), true);
  await page.locator('#handling-agent').click();
  await page.locator('.handling-menu [data-connection="ds"]').click();
  assert.equal(await page.locator('#precheck-daily').isVisible(), false);
  await page.locator('#handling-agent').click();
  await page.locator('.handling-menu [data-connection="oc"]').click();
  assert.equal(await page.locator('#precheck-daily').isChecked(), true);
  for (const checked of [false, true]) {
    await page.locator('#precheck-daily').click();
    await page.locator('#dialog [data-action="close"]').click();
    await entry.click();
    await page.locator('#precheck-start:enabled').waitFor();
    assert.equal(await page.locator('#precheck-daily').isChecked(), checked);
    assert.equal(await page.evaluate(() => sent.some((req) => req.method === 'precheck_start')), false);
  }
  await page.evaluate(() => {
    closeModal();
    window.savedOptions = { connection_id: 'oc', project: { id: 'p', cwd: 'D:/sample' }, focus: ['待处理'] };
  });
  await entry.click();
  await page.locator('#precheck-start:enabled').waitFor();
  assert.equal(await page.locator('[data-precheck-ignore]:checked').count(), 0);
  assert.equal(await page.locator('#handling-instructions').inputValue(), '');
  await page.evaluate(() => { closeModal(); delete window.savedOptions; });
  await entry.click();
  await page.locator('#precheck-start:enabled').waitFor();
  await page.locator('#handling-model').click();
  await page.locator('[data-model="demo/a"]').click();
  await page.locator('#handling-effort').click();
  await page.locator('[data-effort="ultra"]').click();
  await page.locator('.precheck-focus label').last().click();
  await page.getByText('更多设置', { exact: true }).click();
  await page.check('[data-precheck-ignore]');
  await page.fill('#handling-instructions', '先核实期限');
  await page.locator('[data-handle="preview"]').click();
  await page.getByText('完整说明', { exact: true }).waitFor();
  await page.evaluate(() => syncPrecheck({ waiting: true, active: true, can_open: true, last: 1 }));
  assert.equal(await page.locator('#precheck-label').textContent(), 'AI预研中');
  assert.equal(await page.locator('#precheck-start').isVisible(), false);
  assert.ok(await page.locator('#precheck-stop').isVisible());
  await page.evaluate(() => syncPrecheck({ waiting: false, active: true, last: 1 }));
  assert.equal(await page.locator('#precheck-label').textContent(), 'AI预研中');
  await page.evaluate(() => syncPrecheck({ waiting: false, active: false, last: 1 }));
  assert.equal(await page.locator('#precheck-label').textContent(), '预研已暂停');
  await page.evaluate(() => syncPrecheck(null, true));
  assert.equal(await page.locator('#precheck-label').textContent(), '预研已暂停');
  assert.ok(await page.locator('#precheck-start').isVisible());
  await page.evaluate(() => syncPrecheck(null));
  assert.equal(await page.locator('#precheck-label').textContent(), '常驻预研');
  await page.locator('#precheck-start').click();
  const args = await page.evaluate(() => sent.find((r) => r.method === 'precheck_start').params);
  assert.equal(args.daily, true);
  assert.equal(args.options.connection_id, 'oc');
  assert.equal(args.options.model, 'demo/a');
  assert.equal(args.options.effort, 'ultra');
  assert.equal(args.options.project.cwd, 'D:/sample');
  assert.equal(args.options.instructions, '先核实期限');
  assert.deepEqual(args.options.focus, ['待处理', '处理中', '被阻塞', '延后处理']);
  assert.deepEqual(args.options.ignore_schedule, ['a']);
  await page.evaluate(() => { window.daily = false; window.auto = null; });
  await entry.click();
  await page.locator('#precheck-start:enabled').waitFor();
  assert.equal(await page.locator('#precheck-daily').isChecked(), false);
  assert.doesNotMatch(await page.locator('#toast').textContent(), /Cannot read/);
  assert.deepEqual(errors, []);
});

test('handling always confirms the saved project and model without reusing instructions', async (t) => {
  const { page, errors } = await offlinePage(t);
  await page.evaluate(() => {
    state = { tasks: [{ id: 't' }], handling: [], config: {}, updates: { status: 'idle' } };
    selected = 't';
    window.refreshState = async () => {};
    window.picks = [];
    window.suggestion = '';
    window.models = [{ model:'demo/m', displayName:'示例模型', providerName:'演示',
      supportedReasoningEfforts:[{reasoningEffort:'high'}, {reasoningEffort:'max'}] }];
    window.projects = [{id:'p',name:'资料',cwd:'D:/docs'}, {id:'s',name:'示例项目',cwd:'D:/sample'}];
    window.ipc.postMessage = (json) => {
      const req = JSON.parse(json), p = req.params;
      sent.push(req);
      if (req.method === 'handling_start') picks = [{ connection_id:p.connection_id, cwd:p.cwd, model:p.model, effort:p.effort }];
      const results = {
        handling_prepare: { connections:[{id:'oc',driver:'opencode',name:'OpenCode',models}], picks, suggested:suggestion, prompt:'合成说明' },
        handling_projects: projects, handling_start:{run_id:'r'}, handling_open:null,
      };
      if (req.method in results) window.receive({ id:req.id, ok:true, data:results[req.method] });
    };
    $('#view').innerHTML = '<div class="detail-actions">' + handlingButton('t') + '</div>';
  });
  const start = page.locator('[data-handle="start"]'), submit = page.locator('[data-handle="submit"]');
  const starts = () => page.evaluate(() => sent.filter((r) => r.method === 'handling_start').map((r) => r.params));
  await start.click();
  await page.locator('#handling-project').click();
  await page.locator('.handling-menu [data-project="s"]').click();
  await page.locator('#handling-model').click();
  await page.locator('.handling-menu input').fill('演示');
  assert.equal(await page.locator('.handling-menu [data-model]').count(), 1);
  await page.locator('.handling-menu [data-model="demo/m"]').click();
  await page.locator('#handling-effort').click();
  assert.deepEqual(await page.locator('.handling-menu [data-effort]').allTextContents(), ['default','high','max']);
  await page.locator('.handling-menu [data-effort="max"]').click();
  await page.locator('[data-handle="preview"]').click();
  assert.equal(await page.locator('#handling-text').textContent(), '合成说明');
  await page.fill('#handling-instructions', '只限本次');
  await submit.click();
  await start.click();
  assert.equal((await starts()).length, 1);
  assert.equal(await page.locator('#handling-instructions').inputValue(), '');
  assert.equal(await page.locator('.handling-split button').count(), 1);
  await submit.click();
  const launches = await starts();
  assert.equal(launches.length, 2);
  assert.equal(launches[0].instructions,'只限本次');
  assert.deepEqual(launches[1], { ...launches[0], instructions:'' });
  assert.equal(launches[1].model,'demo/m');
  assert.equal(launches[1].effort,'max');
  assert.equal(launches[1].cwd,'D:/sample');
  assert.equal(await submit.count(),0);
  await start.click();
  assert.equal(await page.locator('#handling-effort').textContent(),'max');
  assert.equal(await page.locator('#handling-project').getAttribute('title'),'D:/sample');
  await page.locator('#handling-project').click();
  await page.locator('.handling-menu [data-project="p"]').click();
  assert.equal(await page.locator('#handling-model').textContent(),'跟随客户端');
  assert.equal(await page.locator('#handling-effort').isVisible(),false);
  await page.locator('#dialog [data-action="close"]').click();
  await page.evaluate(() => { suggestion = 'p'; });
  await start.click();
  assert.equal(await page.locator('#handling-project').getAttribute('title'),'D:/docs');
  await page.locator('#dialog [data-action="close"]').click();
  await page.evaluate(() => { suggestion = ''; models[0].supportedReasoningEfforts.pop(); });
  await start.click();
  assert.equal(await submit.isDisabled(), true);
  assert.match(await page.locator('#handling-project-note').textContent(), /推理强度已不可用/);
  await page.locator('#handling-effort').click();
  assert.deepEqual(await page.locator('.handling-menu [data-effort]').allTextContents(), ['default','high']);
  await page.locator('.handling-menu [data-effort="high"]').click();
  assert.equal(await submit.isEnabled(), true);
  await page.locator('#dialog [data-action="close"]').click();
  await page.evaluate(() => { models = []; });
  await start.click();
  assert.equal(await submit.isDisabled(),true);
  assert.match(await page.locator('#handling-project-note').textContent(), /模型已不可用/);
  await page.locator('#handling-model').click();
  await page.locator('.handling-menu [data-model=""]').click();
  assert.equal(await submit.isEnabled(),true);
  await page.locator('#dialog [data-action="close"]').click();
  await page.evaluate(() => {
    state.handling = [{ id:'r',task_id:'t',thread_id:'s',driver:'opencode',status:'completed' }];
    $('.detail-actions').innerHTML = handlingButton('t');
  });
  await start.click();
  assert.equal(await page.evaluate(() => sent.at(-1).method),'handling_open');
  await page.locator('[data-handling-menu="restart"]').click();
  await page.getByRole('menuitem',{name:'重新处置'}).click();
  assert.ok(await submit.isVisible());
  assert.equal((await starts()).length, 2);
  assert.deepEqual(errors, []);
});
