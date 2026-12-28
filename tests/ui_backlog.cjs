// Offline UI checks with synthetic RPC replies; no desktop clients are opened.
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const test = require('node:test');

const root = join(__dirname, '..');
function load(context, ...scripts) {
  for (const name of scripts)
    vm.runInContext(readFileSync(join(root, 'assets/ui/scripts', name + '.js'), 'utf8'), context);
}

function handlingFixture() {
  const elements = new Map();
  for (const selector of ['#handling-agent', '#handling-model', '#handling-effort', '#handling-models', '#handling-project', '#handling-project-note', '#dialog [data-handle="submit"]', '#handling-instructions'])
    elements.set(selector, { value: '合成补充说明', dataset: {}, getAttribute() {}, setAttribute() {}, classList: { toggle() {} } });
  const listeners = [];
  const context = vm.createContext({
    document: { addEventListener(type, handler) { listeners.push([type, handler]); } },
    addEventListener() {},
    $: (selector) => elements.get(selector), esc: String, icon: () => '',
    state: { handling: [] }, selected: 'task',
    setModal(html) { context.modal = html; },
    connections: [
      { id: 'codex', driver: 'codex', name: 'Codex', models: [] },
      { id: 'dsh', driver: 'dsh', name: 'DSH', models: [{ model: 'm', supportedReasoningEfforts: [{ reasoningEffort: 'high' }] }] },
    ],
    projects: [], picks: [],
    async rpc(method, params) {
      if (method === 'handling_prepare') return { connections: context.connections, prompt: '合成提示词', suggested: '', picks: context.picks };
      assert.equal(method, 'handling_projects');
      context.projects.push(params.connection_id);
      return [{ id: params.connection_id + ':p', name: '合成项目', cwd: 'C:/synthetic' }];
    },
  });
  load(context, 'handling');
  const [picker, action] = listeners.filter(([type]) => type === 'click').map(([, handler]) => handler);
  context.projectOption = async (dataset, kind = 'project') => {
    vm.runInContext(`handlingMenu = { kind: '${kind}', el: { remove() {} }, anchor: { setAttribute() {} } }`, context);
    const button = { dataset }, event = { target: { closest(selector) {
      return selector === '.handling-menu button' || (selector === '[data-handle]' && dataset.handle) ? button : null;
    } } };
    await picker(event);
    await action(event);
  };
  load(context, 'ai-connections');
  context.choose = async (connection, model) => {
    await context.projectOption({ connection }, 'agent');
    if (model) await context.projectOption({ model }, 'model');
  };
  return context;
}

test('an unsent draft remembers only the available client in memory', async () => {
  const c = handlingFixture();
  await vm.runInContext('beginHandling("task")', c);
  assert.equal(c.projects.at(-1), 'codex');
  assert.match(vm.runInContext('handlingMenuItems("agent", "")', c), /data-connection="dsh"/);
  await c.choose('dsh', 'm');
  await vm.runInContext('beginHandling("task")', c);
  assert.equal(c.projects.at(-1), 'dsh');
  assert.equal(vm.runInContext('handlingChoices.pick.model', c), '', 'only the client is remembered');
  assert.match(c.$('#handling-agent').innerHTML, /DSH/);
  c.connections = c.connections.filter((connection) => connection.driver === 'codex');
  await vm.runInContext('beginHandling("task")', c);
  assert.equal(c.projects.at(-1), 'codex');
  assert.doesNotMatch(vm.runInContext('handlingMenuItems("agent", "")', c), /DSH|dsh/);
  c.connections = [];
  const count = c.projects.length;
  await assert.rejects(vm.runInContext('beginHandling("task")', c), /请先在设置中添加/);
  assert.equal(c.projects.length, count);
  const reopened = handlingFixture();
  await vm.runInContext('beginHandling("task")', reopened);
  assert.equal(reopened.projects.at(-1), 'codex');
});

test('saved Codex and DSH projects still open the instructions before launch', async () => {
  for (const driver of ['codex', 'dsh']) {
    const c = handlingFixture();
    c.picks = [{ connection_id: driver, cwd: 'C:/synthetic', model: '', effort: '' }];
    await vm.runInContext('handlingActions.start("task")', c);
    assert.deepEqual(c.projects, [driver]);
    assert.match(c.modal, /补充说明/);
  }
});

test('switching clients refreshes projects and preserves the instruction draft', async () => {
  const c = handlingFixture();
  await vm.runInContext('beginHandling("task")', c);
  await c.choose('dsh', 'm');
  assert.equal(vm.runInContext('handlingChoices.project', c), 'dsh:p');
  assert.equal(vm.runInContext('$("#handling-instructions").value', c), '合成补充说明');
  assert.match(c.$('#handling-agent').innerHTML, /DSH/);
  assert.equal(c.$('#handling-models').hidden, false);
  assert.equal(c.$('#handling-effort').hidden, false);
  assert.match(vm.runInContext('handlingMenuItems("effort", "")', c), /data-effort="high".*>high<\/span>/);
  await c.projectOption({ effort: 'high' }, 'effort');
  assert.match(c.$('#handling-effort').innerHTML, /high/);
  await c.choose('codex');
  assert.equal(vm.runInContext('handlingChoices.project', c), 'codex:p');
  assert.doesNotMatch(c.$('#handling-agent').innerHTML, /默认模型|<small>/);
  assert.equal(c.$('#handling-models').hidden, true);
  assert.equal(c.$('#handling-effort').hidden, true);
});

test('DSH launch confirms the first turn after the picker is closed', async () => {
  const c = handlingFixture(), notices = [];
  await c.beginHandling('task');
  await c.choose('dsh', 'm');
  Object.assign(c, {
    async rpc(method, p) {
      assert.equal(method, 'handling_start');
      assert.equal(p.connection_id, 'dsh');
      assert.equal(p.model, 'm');
      return { run_id: 'new' };
    },
    closeModal() {}, refreshState() {}, toast: (s) => notices.push(s),
  });
  await vm.runInContext('handlingActions.submit("task")', c);
  assert.equal(notices.length, 1);
  assert.match(notices[0], /首轮.*DSH/);
});

test('OpenCode lists and searches its projects, remembers the task folder and only browses on request', async () => {
  const c = handlingFixture(), copied = [], paths = [], calls = [], notices = [];
  c.connections = [{ id: 'oc', name: 'OpenCode', driver: 'opencode', models: [] }];
  const rpc = c.rpc;
  c.rpc = async (method, p) => {
    if (method === 'handling_prepare') return { ...await rpc(method, p), folder: { id: 'c:\\OLD', cwd: 'c:\\OLD', name: '旧名称' } };
    if (method === 'handling_projects') return [
      ...await rpc(method, p), { id: 'oc:old', cwd: 'C:/old', name: '已登记项目' },
    ];
    if (method === 'pick') { paths.push(p.default_path); return c.picked; }
    if (method === 'handling_start' || method === 'handling_open') { calls.push([method, p]); return method === 'handling_start' ? { run_id: 'new' } : null; }
    return rpc(method, p);
  };
  Object.assign(c, { copyText: async value => copied.push(value), closeModal() {}, refreshState() {}, toast: (s) => notices.push(s) });
  await c.beginHandling('task');
  assert.deepEqual(c.projects, ['oc']);
  assert.equal(vm.runInContext('handlingChoices.project', c), 'oc:old');
  assert.equal(vm.runInContext('handlingChoices.list.length', c), 2);
  assert.match(c.$('#handling-project').innerHTML, /已登记项目/);
  const menu = query => vm.runInContext('handlingMenuItems("project", ' + JSON.stringify(query) + ')', c);
  assert.match(menu('已登记'), /data-project="oc:old"/);
  assert.doesNotMatch(menu('synthetic'), /oc:old/);
  assert.match(menu('synthetic'), /data-project="oc:p"/);
  assert.match(menu('无匹配'), /浏览本机目录/);
  await c.projectOption({ project: 'oc:p' });
  assert.equal(c.$('#handling-project').title, 'C:/synthetic');
  assert.deepEqual(paths, []);
  c.picked = 'c:\\OLD';
  await c.projectOption({ handle: 'folder' });
  assert.equal(vm.runInContext('handlingChoices.list.length', c), 2);
  assert.match(c.$('#handling-project').innerHTML, /已登记项目/);
  c.picked = 'D:/new folder';
  await c.projectOption({ handle: 'folder' });
  c.picked = null;
  await c.projectOption({ handle: 'folder' });
  assert.deepEqual(paths, ['C:/synthetic', 'C:/old', 'D:/new folder']);
  assert.equal(c.$('#handling-project').title, 'D:/new folder');
  assert.match(c.$('#handling-project').innerHTML, /new folder/);
  assert.equal(c.$('#handling-effort').hidden, true);
  await vm.runInContext('handlingActions.submit("task")', c);
  c.state.handling = [{ id: 'new', task_id: 'task', driver: 'opencode', status: 'completed', thread_id: 'ses_test' }];
  await vm.runInContext('handlingActions.start("task")', c);
  assert.equal(calls[0][1].cwd, 'D:/new folder');
  await c.beginHandling('task');
  await c.projectOption({ project: 'oc:old' });
  await vm.runInContext('handlingActions.submit("task")', c);
  assert.equal(calls[2][1].cwd, 'C:/old');
  assert.equal(calls[2][1].project_name, '已登记项目');
  assert.deepEqual(calls.map(x => x[0]), ['handling_start', 'handling_open', 'handling_start']);
  assert.deepEqual(copied, []);
  assert.deepEqual(notices, ['已在OpenCode发起处置', '已在OpenCode发起处置']);
  assert.doesNotMatch(c.modal, /按回车/);
});

test('an empty OpenCode catalog still allows browsing and other clients keep their own menu', async () => {
  const c = handlingFixture(), original = c.rpc;
  c.connections.push({ id: 'oc', name: 'OpenCode', driver: 'opencode', models: [] });
  c.rpc = (method, p) => method === 'handling_projects' && p.connection_id === 'oc' ? [] : original(method, p);
  await c.beginHandling('task');
  assert.doesNotMatch(vm.runInContext('handlingMenuItems("project", "")', c), /浏览本机目录/);
  await c.choose('oc');
  assert.match(vm.runInContext('handlingMenuItems("project", "")', c), /浏览本机目录/);
  assert.equal(c.$('#handling-project').disabled, false);
  assert.equal(c.$('#dialog [data-handle="submit"]').disabled, true);
  c.rpc = () => 'D:/chosen';
  await c.projectOption({ handle: 'folder' });
  assert.equal(c.$('#handling-project').title, 'D:/chosen');
  assert.equal(c.$('#dialog [data-handle="submit"]').disabled, false);
});

test('Antigravity hides model controls, remembers its picked folder, and copies paste kickoff', async () => {
  const c = handlingFixture(),
    original = c.rpc,
    copied = [],
    notices = [];
  c.connections.push({ id: 'ag', name: 'Antigravity', driver: 'antigravity', models: [] });
  c.copyText = async (text) => {
    copied.push(text);
    return true;
  };
  c.toast = (text) => notices.push(text);
  c.closeModal = () => {};
  c.refreshState = async () => {};
  c.rpc = async (method, p) => {
    if (method === 'handling_prepare')
      return {
        connections: c.connections,
        prompt: '合成提示词',
        suggested: '',
        folder: null,
        picks: [{ connection_id: 'ag', cwd: 'D:/saved-ag', model: '', effort: '' }],
      };
    if (method === 'handling_projects' && p.connection_id === 'ag') return [];
    if (method === 'handling_start') return { run_id: 'r-ag', paste: '首句内容' };
    return original(method, p);
  };
  await c.beginHandling('task');
  await c.choose('ag');
  assert.equal(c.$('#handling-models').hidden, true);
  assert.equal(c.$('#handling-project').title, 'D:/saved-ag');
  assert.match(vm.runInContext('handlingMenuItems("project", "")', c), /浏览本机目录/);
  await vm.runInContext('handlingActions.submit("task")', c);
  assert.deepEqual(copied, ['首句内容']);
  assert.deepEqual(notices, ['已复制首句并打开Antigravity，请新建对话粘贴并发送']);
});

test('API protocol defaults to Chat Completions and a saved Responses connection reopens selected', () => {
  const host = {};
  const fields = new Map('name driver path base protocol key-env stream key key-clear model-id'.split(' ')
    .map(k => ['[data-ai-' + k + ']', { value: '', focus() {} }]));
  const form = { querySelector: key => fields.get(key), remove() {} };
  const c = vm.createContext({ document: { addEventListener() {} }, esc: String, structuredClone,
    $: key => key === '#new-connection-editor' ? host : key === '#connection-form' ? form : fields.get(key) });
  load(c, 'model-routes', 'ai-connections');
  vm.runInContext('connectionTypeChanged = () => {}; renderConnectionModels = () => {}', c);
  const driver = fields.get('[data-ai-driver]'), protocol = fields.get('[data-ai-protocol]');
  driver.value = 'api';
  protocol.value = 'chat';
  vm.runInContext('editConnection({ id: "fixture", driver: "api", models: [] }, true)', c);
  assert.doesNotMatch(host.innerHTML, /value="responses" selected/);
  assert.equal(vm.runInContext('connectionDraft().responses', c), false);
  protocol.value = 'responses';
  c.saved = vm.runInContext('connectionDraft()', c);
  assert.equal(c.saved.responses, true);
  vm.runInContext('closeConnectionEditor(); editConnection(saved, true)', c);
  assert.match(host.innerHTML, /value="responses" selected/);
  assert.match(vm.runInContext('connectionCard(saved)', c), />Responses<\/span>/);
  driver.value = 'dsh';
  assert.equal(vm.runInContext('connectionDraft().responses', c), false);
});

test('refreshing models keeps the current selection and leaves newly discovered models unchecked', async () => {
  const nodes = new Map(), models = [{ model: 'a' }, { model: 'b' }];
  const c = vm.createContext({ document: { addEventListener() {} }, esc: String,
    $: key => { if (!nodes.has(key)) nodes.set(key, {}); return nodes.get(key); },
    connectionEditor: { connection: { name: '合成连接' }, request: 0, models: [] },
    rpc: async method => { assert.equal(method, 'models'); return { models }; },
  });
  load(c, 'ai-connections');
  c.connectionDraft = () => ({ driver: 'api', base_url: 'https://example.invalid/v1', models: c.connectionEditor.models });
  c.connectionValue = () => JSON.stringify(c.connectionDraft());
  await c.discoverConnectionModels();
  assert.equal(c.connectionEditor.models.length, 0);
  const rows = () => nodes.get('#connection-models').innerHTML;
  assert.doesNotMatch(rows(), / checked/);
  c.connectionEditor.models = [c.connectionEditor.catalog[1], { model: 'manual' }];
  models[1].displayName = '更新后的名称';
  models.push({ model: 'new' });
  await c.discoverConnectionModels();
  assert.deepEqual(Array.from(c.connectionEditor.models, m => m.model), ['b', 'manual']);
  assert.equal(c.connectionEditor.models[0].displayName, '更新后的名称');
  assert.match(rows(), /data-ai-model-toggle="1" checked/);
  assert.doesNotMatch(rows(), /data-ai-model-toggle="[02]" checked/);
  assert.equal(nodes.get('#connection-status').textContent.includes('3 个模型'), true);
  models.length = 0;
  await c.discoverConnectionModels();
  assert.deepEqual(Array.from(c.connectionEditor.models, m => m.model), ['b', 'manual']);
});

test('settings embeds system prompts before storage and omits the handling model route', async () => {
  const c = vm.createContext({
    document: { addEventListener() {} }, page: 'settings', esc: String, date: String,
    state: {
      version: '1.0.0',
      updates: { status: 'idle' },
      config: { auto_start: true, auto_update: true, codex: '', ai_connections: [], model_profiles: { review: { reasoning_effort: 'max' } }, leaders: [] },
    },
    $: () => null,
    closeConnectionEditor() {}, tagPriorityFields: () => '', retentionSummary: () => '',
    readSettingsValues: () => ({}), syncUpdateControls() {},
    renderSources() {}, renderPromptHistory() {}, renderMemory() {},
    setHtml(selector, html) { assert.equal(selector, '#view'); c.html = html; },
  });
  load(c, 'updates', 'settings', 'model-routes');
  vm.runInContext('loadModels = () => {}; syncAutomationControls = () => {}', c);
  await vm.runInContext('renderSettings()', c);
  const settings = c.html;
  assert.match(settings, /id="cfg-auto-start"[^>]*checked/);
  assert.equal(vm.runInContext('settingKeys["cfg-auto-start"]', c), 'auto_start');
  assert.ok(settings.indexOf('data-settings-target="system-prompts"') < settings.indexOf('data-settings-target="storage"'));
  assert.ok(settings.indexOf('id="settings-system-prompts"') < settings.indexOf('id="settings-storage"'));
  assert.match(settings, /data-settings-target="system-prompts"[\s\S]*data-settings-target="memory"[\s\S]*data-settings-target="storage"/);
  assert.match(settings, /id="settings-system-prompts"[\s\S]*id="settings-memory"[\s\S]*id="settings-storage"/);
  assert.match(settings, /id="settings-prompt-content" data-preserve-content/);
  assert.doesNotMatch(settings, /data-page="prompts"/);
  assert.match(settings, /data-model-profile="analysis"/);
  assert.match(settings, /data-model-profile="review"/);
  assert.match(settings, /data-model-profile="report"[\s\S]*?value="__review__" selected>沿用归档分析/);
  assert.match(settings, /value="max">max<\/option>/);
  assert.match(settings, /data-model-profile="filter"/);
  assert.doesNotMatch(settings, /cfg-handling|data-model-profile="handling"/);
  const effort = { value: 'max' };
  c.$ = (id) => id === '#cfg-review-effort' ? effort : { value: 'm' };
  vm.runInContext(`profileCatalogs.review = [{ model: 'm', supportedReasoningEfforts: [
    { reasoningEffort: 'max' }, { reasoningEffort: 'ultra' }] }]; updateEfforts(true, 'cfg-review-model')`, c);
  assert.equal(effort.value, 'max');
  assert.equal(effort.innerHTML, '<option value="">default</option><option value="max">max</option><option value="ultra">ultra</option>');
  vm.runInContext("profileCatalogs.review[0].supportedReasoningEfforts.unshift({reasoningEffort:'default'}); updateEfforts(false, 'cfg-review-model')", c);
  assert.equal(effort.value, 'default');
  assert.equal(effort.innerHTML.match(/>default</g).length, 1);
});

test('scope clicks combine and remove filters across the active and archive lists', async () => {
  const listeners = [], requests = [];
  const c = vm.createContext({
    document: { addEventListener(type, fn) { if (type === 'click') listeners.push(fn); } },
    window: { addEventListener() {} }, $: () => ({ addEventListener() {} }), closeBacklog() {}, toast: assert.fail,
    taskScopes: ['待处理'], query: '合成', quickView: '', taskFocusViews: {},
    tagSelection: () => ({ 类型: ['查询'] }), prioritySelection: () => ['高'], structuredClone,
  });
  load(c, 'task-feed', 'events');
  c.renderTasks = () => requests.push(c.taskFeedRequest());
  for (const tab of ['处理中', '归档', '待处理', '处理中', '归档'])
    await listeners[0]({ target: { closest: () => ({ dataset: { tab }, closest: () => null }) } });
  const results = JSON.parse(JSON.stringify(requests));
  assert.deepEqual(results.map(([method, p]) => [method, p.scope]), [
    ['active_tasks_query', ['待处理', '处理中']], ['active_tasks_query', ['待处理', '处理中', '归档']],
    ['active_tasks_query', ['处理中', '归档']], ['archived_tasks_query', ['归档']], ['active_tasks_query', []],
  ]);
  for (const [, p] of results) {
    assert.equal(p.query, '合成');
    assert.deepEqual(p.tag_filters, { 类型: ['查询'] });
    assert.deepEqual(p.priorities, ['高']);
  }
});

test('a saved focus restores its own filters and a renamed default keeps its scope', async () => {
  const events = {};
  const filters = { scope: ['归档', '被阻塞'], query: '合成', view: '', tag_filters: { 类型: ['核对'] }, priorities: ['高'] };
  const c = vm.createContext({
    window: { addEventListener() {} }, document: { addEventListener(type, fn) { events[type] ??= fn; } },
    $: () => ({ addEventListener() {} }), closeBacklog() {}, toast: assert.fail, leaveSettings: async () => true,
    render() {}, renderFocusViews() {}, saveTagFilters() {}, tagSelection: () => ({}), prioritySelection: () => [], structuredClone,
    state: { focus_views: [{ id: 'custom', name: '需核对', filters }, { id: '待处理', name: '待跟进' }] },
  });
  load(c, 'events');
  const select = (view) => events.click({ target: { closest: () => ({ dataset: { view }, closest: () => null }) } });
  await select('custom');
  assert.equal(c.page, 'tasks');
  assert.deepEqual(c.taskScopes, filters.scope);
  assert.equal(c.query, filters.query);
  assert.deepEqual(c.selectedTags, filters.tag_filters);
  assert.deepEqual(c.selectedPriorities, filters.priorities);
  c.selectedTags.类型.pop();
  assert.deepEqual(filters.tag_filters.类型, ['核对']);
  await select('待处理');
  assert.deepEqual(Array.from(c.taskScopes), ['待处理']);
});

test('manual filters and sidebar clicks select one matching focus and keep zero counts', async () => {
  const events = {}, html = new Map();
  const filters = { scope: ['被阻塞', '待处理'], view: '', query: '', tag_filters: {}, priorities: [] };
  const c = vm.createContext({
    window: { addEventListener() {} }, document: { addEventListener(type, fn) { events[type] = fn; } },
    $: () => ({ addEventListener() {} }), setHtml: (s, v) => html.set(s, v), clearHtml() {}, shanghaiDay: () => '', esc: String,
    page: 'tasks', selected: '', activeFocus: null, taskScopes: ['待处理'], quickView: '', query: '',
    tagSelection: () => ({}), prioritySelection: () => [], structuredClone, toast: assert.fail, leaveSettings: async () => true,
    pageFeed: () => ({ page: 1, load: async () => {}, dispose() {}, paint() {} }),
    state: { tag_state: { groups: [] }, task_focus_counts: { 待处理: 0, 被阻塞: 1, a: 1, b: 1 },
      focus_views: [{ id: '待处理', name: '待处理' }, { id: '被阻塞', name: '被阻塞' }, { id: 'a', name: '组合甲', filters }, { id: 'b', name: '组合乙', filters }] },
  });
  load(c, 'tasks', 'task-feed', 'events');
  vm.runInContext('closeBacklog = renderTaskList = () => {}; render = renderTasks', c);
  const sidebar = () => html.get('#sidebar-context');
  const select = (view) => events.click({ target: { closest: () => ({ dataset: { view }, closest: () => null }) } });
  await c.renderTasks();
  assert.match(sidebar(), /data-view="待处理" aria-current="true"[^>]*><span[^>]*>待处理<\/span><span>0</);
  const tab = (tab) => events.click({ target: { closest: () => ({ dataset: { tab }, closest: () => null }) } });
  await tab('待处理');
  assert.doesNotMatch(sidebar(), /aria-current="true"/);
  await tab('被阻塞');
  assert.match(sidebar(), /data-view="被阻塞" aria-current="true"/);
  await tab('待处理');
  await tab('被阻塞');
  await tab('被阻塞');
  assert.deepEqual(Array.from(c.taskScopes), ['待处理', '被阻塞']);
  assert.match(sidebar(), /data-view="a" aria-current="true"/);
  await select('a');
  await select('b');
  assert.match(sidebar(), /data-view="a" aria-current="false"/);
  assert.match(sidebar(), /data-view="b" aria-current="true"/);
  c.state.focus_views.find((v) => v.id === 'b').name = '改名后';
  c.state.task_focus_counts.b = 0;
  c.renderFocusViews();
  assert.match(sidebar(), /data-view="b" aria-current="true"[^>]*><span[^>]*>改名后<\/span><span>0</);
  c.page = 'settings';
  c.renderFocusViews();
  assert.doesNotMatch(sidebar(), /aria-current="true"/);
  c.page = 'tasks';
  c.query = '手动筛选';
  await c.renderTasks();
  assert.doesNotMatch(sidebar(), /aria-current="true"/);
  const tagged = { ...filters, query: '  ALPHA', priorities: ['高', '普通'], tag_filters: { 组甲: ['甲', '乙'], 组乙: ['丙'] } };
  c.state.focus_views.push({ id: 'tags', name: '带标签', filters: tagged });
  c.state.task_focus_counts.tags = 0;
  c.tagSelection = () => ({ 组乙: ['丙'], 组甲: ['乙', '甲'] });
  c.prioritySelection = () => ['普通', '高'];
  c.query = 'alpha';
  await c.renderTasks();
  assert.match(sidebar(), /data-view="tags" aria-current="true"/);
  c.state.focus_views = c.state.focus_views.filter((v) => v.id !== 'tags');
  c.renderFocusViews();
  assert.doesNotMatch(sidebar(), /aria-current="true"/);
});

test('dragging a focus requests one move to the indicated side of the target', async () => {
  const calls = [], store = new Map(), list = {};
  const c = vm.createContext({ $: () => list, document: { addEventListener() {} }, window: { addEventListener() {} },
    rpc: async (method, args) => calls.push([method, args]), refreshState() {}, toast: assert.fail });
  load(c, 'task-multi');
  const from = { dataset: { view: '被阻塞' } }, to = { dataset: { view: 'custom' }, getBoundingClientRect: () => ({ top: 20, height: 32 }) };
  const transfer = { get types() { return [...store.keys()]; }, setData: (k, v) => store.set(k, v), getData: (k) => store.get(k) };
  const event = (row, y) => ({ target: { closest: () => row }, clientY: y, dataTransfer: transfer, preventDefault() {} });
  list.ondrop(event(to, 25));
  list.ondragstart(event(from));
  for (const y of [25, 48]) {
    list.ondragover(event(to, y));
    assert.equal(to.dataset.drop, y === 25 ? 'before' : 'after');
    list.ondrop(event(to, y));
    assert.equal(to.dataset.drop, undefined);
  }
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ['focus_view_edit', { action: 'move', id: '被阻塞', target: 'custom', after: false }],
    ['focus_view_edit', { action: 'move', id: '被阻塞', target: 'custom', after: true }],
  ]);
});

test('tool library renders a page from the state snapshot and filters without a request', () => {
  const count = {}, html = new Map();
  const c = vm.createContext({
    document: { addEventListener() {} }, esc: String,
    $: (selector) => { assert.equal(selector, '#tool-count'); return count; },
    setHtml: (selector, content) => html.set(selector, content),
    empty: (title, message) => `${title} ${message}`,
    state: { config: { tools: [
      { id: 'a', name: 'query_items', display_name: '查询事项', description: '按关键字查询合成事项', enabled: true, parameters: [{ name: 'keyword' }] },
      { id: 'b', name: 'read_notes', display_name: '读取笔记', description: '读取合成笔记', enabled: false, parameters: [] },
    ] } },
  });
  load(c, 'tools');
  vm.runInContext('showToolLibrary()', c);
  assert.match(html.get('#view'), /class="page tool-library"/);
  assert.doesNotMatch(html.get('#view'), /dialog-foot|data-action="close"/);
  assert.match(html.get('#tool-list-rows'), /data-tool-edit="a"/);
  assert.match(html.get('#tool-list-rows'), /aria-checked="true"/);
  assert.equal(count.textContent, '2 / 2个工具');
  vm.runInContext('toolQuery = "笔记"; renderToolRows()', c);
  assert.doesNotMatch(html.get('#tool-list-rows'), /data-tool-edit="a"/);
  assert.match(html.get('#tool-list-rows'), /data-tool-edit="b"/);
  assert.equal(count.textContent, '1 / 2个工具');
  vm.runInContext('toolQuery = "不存在"; renderToolRows()', c);
  assert.match(html.get('#tool-list-rows'), /没有匹配的工具/);
  c.state.config.tools = [];
  vm.runInContext('renderToolRows()', c);
  assert.match(html.get('#tool-list-rows'), /还没有工具/);
});

test('report filters select manual or one schedule directly and leave archive pagination independent', () => {
  const listeners = {}, context = vm.createContext({
    document: {addEventListener(type, handler) { listeners[type] = handler; }},
    FormData: class { constructor(form) { return Object.entries(form.values); } },
    state: {report_sources: [{id:'monthly-1',label:'月底汇总'}]},
    esc: String, refreshState() {},
  });
  load(context, 'reports');
  const submit = source => listeners.submit({target:{id:'report-search',values:{query:'合同',from:'2026-02-01',to:'2026-02-28',source}},preventDefault(){}});
  vm.runInContext('archiveOffset=30; reportFilter.offset=60',context);
  submit('monthly-1');
  assert.match(context.reportSearch(),/value="monthly-1" selected>月底汇总/);
  assert.equal(vm.runInContext('reportFilter.offset',context),0);
  assert.equal(vm.runInContext('archiveOffset',context),30);
  submit('');
  assert.match(context.reportSearch(),/value="" selected>手动生成/);
  submit('*');
  assert.equal(vm.runInContext('reportFilter.source',context),null);
});

test('report deletion confirms the chosen ID and keeps report and archive navigation independent', async () => {
  const events = {}, calls = [], html = {}, pages = [];
  const c = vm.createContext({
    document: { addEventListener(kind, fn) { events[kind] = fn; } }, window: { addEventListener() {} },
    $: () => ({ addEventListener() {} }), clearTimeout, esc: String, date: String, reviewTabs: () => '',
    page: 'reports', state: { reports: [{id:'new',label:'周报',time:2},{id:'old',label:'周报',time:1}], report_sources: [] },
    setHtml(id, text) { html[id] = text; }, setModal(text) { html.modal = text; }, closeModal() { delete html.modal; },
    closeBacklog() {}, selectedTask() {}, empty: () => '', toast() {},
    refreshState() { pages.push(vm.runInContext('[reportFilter.source, reportFilter.offset, archiveOffset].join(",")', c)); },
    async modalRequest(button, method, params, done) { calls.push([method, params.id]); await done(); },
  });
  load(c, 'reports', 'events');
  vm.runInContext('reportCard = () => ""; archiveOffset=60', c);
  const click = (dataset) => events.click({target:{closest:() => ({dataset, closest:() => null, getAttribute:() => '删除《周报》（1）'})}});
  c.renderReports();
  assert.match(html['#view'], /data-report-remove="new"/);
  assert.match(html['#view'], /data-report-remove="old"[^<]*>删除<\/button><details/);
  await click({reportRemove:'old'});
  assert.match(html.modal, /周报.* data-id="old"/);
  await click({action:'close'});
  assert.deepEqual(calls, []);
  await click({reportRemove:'old'});
  await click({action:'delete-report',id:'old'});
  assert.deepEqual(calls, [['report_delete','old']]);
  c.page = 'archives';
  c.renderReports();
  assert.doesNotMatch(html['#view'], /data-report-remove/);
  c.page = 'reports';
  c.state.reports = [];
  vm.runInContext('reportFilter.offset=30; reportFilter.source=""', c);
  c.renderReports();
  assert.equal(pages.at(-1), ',0,60');
  vm.runInContext('reportFilter.source="deleted-schedule"', c);
  c.renderReports();
  assert.equal(vm.runInContext('reportFilter.source', c), null);
});

test('archive batch navigation keeps the chosen details across refresh and follows the latest batch', async () => {
  const events = {}, html = new Map(), calls = [];
  const summary = (index, count) => ({id:'end-test', label:'下班归档', time:1, batch_index:index,
    archive_batches:count, ai_summary:{summary:'合成汇总'+index}, delta_count:1});
  const state = {reports:[summary(2,3)], reports_revision:'a'};
  const c = vm.createContext({
    document:{addEventListener(kind, fn) { events[kind]=fn; }, querySelector:() => 'body'},
    CSS:{escape:String}, page:'archives', state, esc:String, date:String, clearTimeout, reviewTabs:() => '',
    setHtml(key, value) { html.set(key, value); },
    async rpc(method, p) {
      assert.equal(method, 'report_detail');
      assert.equal(p.id, 'end-test');
      calls.push([p.section,p.batch]);
      const count = state.reports[0].archive_batches, batch = p.batch ?? count-1;
      return p.section === 'summary' ? {report:summary(batch,count)}
        : {rows:[{detail:'合成变更'+batch}],next_offset:1,total:1};
    },
  });
  load(c, 'reports');
  const select = async index => {
    events.click({target:{closest:()=>({dataset:{reportId:'end-test',reportBatch:String(index)}})}});
    await new Promise(setImmediate);
  };
  c.renderReports();
  assert.match(html.get('#view'), /第3批 \/ 共3批/);
  assert.deepEqual(calls, []);
  await select(1);
  await c.loadReport(state.reports[0], 'delta');
  assert.match(html.get('body'), /合成变更1/);
  assert.deepEqual(calls, [['summary',1],['delta',1]]);
  state.reports[0] = summary(3,4);
  state.reports_revision = 'b';
  c.renderReports();
  await new Promise(setImmediate);
  assert.match(html.get('body'), /第2批 \/ 共4批/);
  await select(2);
  await select(3);
  assert.match(html.get('body'), /合成汇总3/);
  assert.deepEqual(calls.at(-1), ['summary',3]);
  state.reports[0] = summary(4,5);
  state.reports_revision = 'c';
  c.renderReports();
  assert.match(html.get('#view'), /第5批 \/ 共5批/);
});

test('manual and scheduled forms share period choices and only manual reports offer exact dates', () => {
  const controls = {'#r-window':{value:'rolling'},'#r-count':{value:'2'},'#r-unit':{value:'month'},'#r-dates':{}};
  const listeners = {}, context = vm.createContext({document:{
    addEventListener(type,handler){listeners[type]=handler;},
  },$:selector=>controls[selector],esc:String});
  load(context,'forms');
  assert.match(context.periodFields('1:week',true),/id="r-from"/);
  assert.doesNotMatch(context.periodFields('previous:month',false),/id="r-from"/);
  assert.equal(context.readPeriod(),'2:month');
  controls['#r-window'].value='previous';
  listeners.change({target:{id:'r-window',value:'previous'}});
  assert.equal(context.readPeriod(),'previous:month');
  assert.equal(controls['#r-count'].hidden,true);
  listeners.change({target:{id:'r-window',value:'dates'}});
  assert.equal(controls['#r-unit'].hidden,true);
  assert.equal(controls['#r-dates'].hidden,false);
});

test('monthly schedules put the day between frequency and time and show it only for monthly recurrence', () => {
  const fields = { '#s-title': { focus() {} }, '#s-month-group': {}, '#s-weekday-group': {} };
  const context = vm.createContext({
    document: { addEventListener(type, fn) { if (type === 'change') context.change = fn; } },
    $: id => fields[id], esc: String, structuredClone, help: () => '', taskTagEditor: () => '',
    setModal(html) { context.html = html; },
  });
  load(context, 'forms');
  context.scheduleForm({ title: '合成月报', frequency: 'monthly', month_day: 31, time: '09:00', report_period: '1:month' });
  assert.deepEqual([...context.html.matchAll(/id="(s-frequency|s-month|s-time)"/g)].map(m => m[1]), ['s-frequency', 's-month', 's-time']);
  assert.match(context.html, /id="s-month"[^>]*min="1" max="31"[^>]*value="31"/);
  for (const value of ['daily', 'weekly', 'monthly']) {
    context.change({ target: { id: 's-frequency', value } });
    assert.equal(fields['#s-month-group'].hidden, value !== 'monthly');
    assert.equal(fields['#s-weekday-group'].hidden, value !== 'weekly');
  }
});
