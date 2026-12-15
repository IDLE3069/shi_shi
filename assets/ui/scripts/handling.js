// Codex opens a draft, OpenCode accepts a prompt, DSH runs the first turn.

const handlingLabels = {
  waiting: '等待按回车',
  running: '首轮进行中',
  completed: '已交给客户端',
  failed: '启动失败',
  interrupted: '首轮已中断',
};
const handlingClient = (r) => ({ codex: 'Codex', dsh: 'DSH', opencode: 'OpenCode' })[r.driver ?? r.connection.driver];
const taskRun = (id) => (state?.handling || []).find((r) => r.task_id === id);
let handlingChoices = null,
  lastHandlingDriver = '';
const handlingStarting = new Set();

// The detail action: start a session, or go back to the one handed over.
function handlingButton(id) {
  const r = taskRun(id), busy = handlingStarting.has(id) || r?.status === 'running',
    resume = r && (r.thread_id || r.status === 'waiting'),
    label = busy ? 'AI 处置中' : resume ? '在 ' + handlingClient(r) + ' 中继续' : 'AI一键处置';
  const action = resume ? 'data-handling-menu="restart" aria-expanded="false" aria-haspopup="menu"' : 'data-handle="restart"';
  return `<div class="handling-split"><button class="ai-dispose" data-handle="start" data-task-id="${esc(id)}"><span class="ai-mark">${icon('prompts')}</span>${label}</button>${busy ? '' : `<button class="ai-dispose" ${action} data-task-id="${esc(id)}" aria-label="${resume ? '重新处置' : '启动设置'}">${icon('chevron')}</button>`}</div>`;
}
function handlingBadge(id) {
  const r = taskRun(id);
  if (r?.status === 'running')
    return `<span class="badge blue" data-handling-status="running"><span class="spin"></span>${handlingClient(r)} 处置中</span>`;
  return r?.status === 'failed' ? '<span class="badge" data-handling-status="failed">AI 处置失败</span>' : '';
}
function handlingNote(t) {
  const r = taskRun(t.id);
  if (!r || r.status === 'running') return '';
  const where = r.status === 'failed' ? handlingLabels.failed : r.thread_id
    ? `已交给 ${esc(handlingClient(r))}${r.project_name ? ` · ${esc(r.project_name)}` : ''}`
    : r.status === 'waiting' ? `等你在 ${handlingClient(r)} 按回车` : esc(handlingLabels[r.status] || r.status);
  return `<section class="handling-note"><span class="helper">${where}</span>${r.error ? `<span class="helper error-text">${esc(r.error)}</span>` : ''}</section>`;
}

// ---------------------------------------------------------------- pickers

const handlingConnection = (id) => handlingChoices?.connections.find((c) => c.id === id);
const handlingModelName = (m) => [m.providerName, m.displayName || m.model].filter(Boolean).join(' / ');
function handlingProject() {
  const c = handlingChoices;
  return c.list && c.list.find((p) => p.id === c.project);
}
function restoreHandlingPick() {
  const c = handlingChoices, project = handlingProject();
  const saved = project && c.picks.find((p) => p.connection_id === c.pick.connection && launcherIdentity(p.cwd) === launcherIdentity(project.cwd));
  c.pick.model = saved ? saved.model : '';
  c.pick.effort = saved ? saved.effort : '';
  syncHandlingStart();
}

let handlingMenu = null;
function closeHandlingMenu(focus = false) {
  const menu = handlingMenu;
  if (!menu) return;
  handlingMenu = null;
  menu.el.remove();
  menu.anchor.setAttribute('aria-expanded', 'false');
  if (focus && menu.anchor.isConnected) menu.anchor.focus({ preventScroll: true });
}
function handlingMenuItems(kind, query) {
  const q = query.trim().toLowerCase(),
    hit = (...texts) =>
      !q ||
      texts.some((t) =>
        String(t || '')
          .toLowerCase()
          .includes(q),
      );
  const option = (attrs, selected, body, title = '') =>
    `<button type="button" role="option" ${attrs} aria-selected="${selected}" ${title ? `title="${esc(title)}"` : ''}>${selected ? icon('check') : '<span class="icon"></span>'}<span class="handling-option-text">${body}</span></button>`;
  if (kind === 'project') {
    const current = handlingChoices.project;
    const projects = (handlingChoices.list || [])
      .filter((p) => hit(p.name, p.cwd))
      .map((p) =>
        option(
          `data-project="${esc(p.id)}"`,
          p.id === current,
          `<b>${esc(p.name)}</b><small>${esc(p.cwd)}</small>`,
          p.cwd,
        ),
      )
      .join('');
    return handlingConnection(handlingChoices.pick.connection).driver === 'opencode'
      ? projects + option('data-handle="folder"', false, '<span>浏览本机目录…</span>')
      : projects;
  }
  const { pick, connections } = handlingChoices;
  if (kind === 'agent') return connections.filter((c) => hit(c.name, handlingClient(c)))
    .map((c) => option(`data-connection="${esc(c.id)}"`, c.id === pick.connection, `<span>${esc(c.name)}</span>`, c.name)).join('');
  if (kind === 'effort') return handlingChoices.efforts.map((e) =>
    option(`data-effort="${esc(e)}"`, e === pick.effort, `<span>${esc(e ? e : 'default')}</span>`)).join('');
  const models = handlingConnection(pick.connection).models;
  return [{ model: '', displayName: '跟随客户端' }, ...models]
    .filter((m) => hit(handlingModelName(m), m.model))
    .map((m) => option(`data-model="${esc(m.model)}"`, m.model === pick.model,
      `<span>${esc(handlingModelName(m))}</span>`, m.model)).join('') +
    (models.length ? '' : '<p class="helper">请在设置的AI接入中勾选模型</p>');
}
function renderHandlingMenu() {
  const { el, kind, input, anchor } = handlingMenu;
  const list = el.querySelector('.handling-menu-list');
  if (kind === 'restart') {
    list.innerHTML = `<button role="menuitem" data-handle="restart" data-task-id="${esc(anchor.dataset.taskId)}">重新处置</button>`;
    return;
  }
  list.innerHTML = handlingMenuItems(kind, input ? input.value : '') || '<p class="helper">没有匹配项</p>';
}
function openHandlingMenu(anchor) {
  closeHandlingMenu();
  const kind = anchor.dataset.handlingMenu,
    bounds = (anchor.closest('.dialog, .handling-window') || document.body).getBoundingClientRect();
  const el = document.createElement('div');
  el.className = 'handling-menu';
  const search = { project: '搜索项目或路径', agent: '搜索Agent', model: '搜索模型或供应商' }[kind];
  el.innerHTML = `${search ? `<input type="search" aria-label="${search}" placeholder="${search}" autocomplete="off">` : ''}<div class="handling-menu-list" role="${kind === 'restart' ? 'menu' : 'listbox'}"></div>`;
  document.body.append(el);
  handlingMenu = { el, kind, anchor, input: el.querySelector('input') };
  renderHandlingMenu();
  const a = anchor.getBoundingClientRect(),
    left = Math.max(bounds.left + 8, 8),
    right = Math.min(bounds.right - 8, innerWidth - 8);
  el.style.width = `${Math.min(search ? Math.max(a.width, 320) : Math.max(a.width, 128), right - left)}px`;
  const below = innerHeight - a.bottom - 12,
    above = a.top - 12,
    up = below < el.offsetHeight && above > below;
  el.style.maxHeight = `${Math.min(420, up ? above : below)}px`;
  el.style.left = `${Math.max(left, Math.min(a.left, right - el.offsetWidth))}px`;
  el.style.top = `${up ? a.top - 4 - el.offsetHeight : a.bottom + 4}px`;
  anchor.setAttribute('aria-expanded', 'true');
  (handlingMenu.input ?? el.querySelector('button')).focus({ preventScroll: true });
}
function selectHandlingFolder(c, folder) {
  const path = launcherIdentity(folder.cwd);
  const match = c.list.find((p) => launcherIdentity(p.cwd) === path);
  if (!match) c.list.push(folder);
  c.folder = match ?? folder;
  c.project = c.folder.id;
}
async function chooseHandlingConnection(id) {
  const c = handlingChoices;
  if (c.loading === id) return;
  const agent = handlingConnection(id);
  c.pick = { connection: id, model: '', effort: '' };
  c.loading = id;
  c.error = '';
  c.list = null;
  c.project = '';
  syncHandlingStart();
  let list = [],
    error = '';
  try {
    list = await rpc('handling_projects', { connection_id: id });
  } catch (e) {
    error = e.message;
  }
  if (handlingChoices !== c || c.loading !== id) return;
  c.loading = '';
  c.list = list;
  c.error = error;
  const last = c.picks.find((p) => p.connection_id === id);
  const suggested = list.find((p) => p.id === c.suggested);
  const previous = last && list.find((p) => launcherIdentity(p.cwd) === launcherIdentity(last.cwd));
  const project = suggested ?? previous ?? list[0];
  if (project) c.project = project.id;
  if (agent.driver === 'opencode' && c.folder) selectHandlingFolder(c, c.folder);
  restoreHandlingPick();
}
document.addEventListener('click', (e) => {
  const anchor = e.target.closest('[data-handling-menu]');
  if (anchor) return handlingMenu?.anchor === anchor ? closeHandlingMenu() : openHandlingMenu(anchor);
  const b = handlingMenu && e.target.closest('.handling-menu button');
  if (!b) return;
  const { kind } = handlingMenu;
  closeHandlingMenu(true);
  const c = handlingChoices;
  if (kind === 'restart') return;
  if (kind === 'project') {
    if (b.dataset.project === undefined) return;
    if (c.project === b.dataset.project) return;
    c.project = b.dataset.project;
    if (handlingConnection(c.pick.connection).driver === 'opencode') c.folder = handlingProject();
    return restoreHandlingPick();
  }
  if (kind === 'agent') {
    if (!c.precheck) lastHandlingDriver = handlingConnection(b.dataset.connection).driver;
    if (c.pick.connection !== b.dataset.connection) return chooseHandlingConnection(b.dataset.connection);
    return;
  }
  if (kind === 'effort') c.pick.effort = b.dataset.effort;
  else if (c.pick.model !== b.dataset.model) {
    c.pick.model = b.dataset.model;
    c.pick.effort = '';
  }
  syncHandlingStart();
});
document.addEventListener('input', (e) => {
  if (handlingMenu && e.target === handlingMenu.input) renderHandlingMenu();
});
document.addEventListener('pointerdown', (e) => {
  if (handlingMenu && !e.target.closest('.handling-menu, [data-handling-menu]')) closeHandlingMenu();
});
addEventListener('resize', () => closeHandlingMenu());
// Captured so Esc closes the menu before it closes the dialog.
document.addEventListener(
  'keydown',
  (e) => {
    if (!handlingMenu || e.isComposing) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopImmediatePropagation();
      return closeHandlingMenu(true);
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const items = [...handlingMenu.el.querySelectorAll('[role="option"]')];
    if (!items.length) return;
    e.preventDefault();
    const at = items.indexOf(document.activeElement),
      next = e.key === 'ArrowDown' ? (at + 1) % items.length : at <= 0 ? items.length - 1 : at - 1;
    items[next].focus();
  },
  true,
);

// ---------------------------------------------------------------- start

function syncHandlingStart() {
  const c = handlingChoices, project = handlingProject(), agent = handlingConnection(c.pick.connection);
  const client = handlingClient(agent), local = agent.driver === 'opencode';
  const model = agent.models.find((m) => m.model === c.pick.model);
  const levels = model && model.supportedReasoningEfforts ? model.supportedReasoningEfforts.map((e) => e.reasoningEffort) : [];
  c.efforts = ['', ...levels.filter((v) => v !== 'default')];
  c.invalid = c.pick.model && !model ? '模型已不可用，请重新选择' :
    !c.efforts.includes(c.pick.effort) ? '推理强度已不可用，请重新选择' : '';
  const field = $('#handling-project');
  if (!field) return;
  $('#handling-models').hidden = !local && (c.precheck || client !== 'DSH');
  $('#handling-effort').hidden = !levels.length && !c.pick.effort;
  const names = {
    agent: agent.name,
    model: model ? handlingModelName(model) : c.pick.model ? c.pick.model : '跟随客户端',
    effort: c.pick.effort ? c.pick.effort : 'default',
  };
  for (const [key, name] of Object.entries(names)) {
    const button = $('#handling-' + key);
    button.innerHTML = `<span class="handling-option-text"><span>${esc(name)}</span></span>${icon('chevron')}`;
    button.title = button.getAttribute('aria-label') + ' · ' + name;
  }
  field.disabled = !c.list || (!local && !c.list.length);
  field.innerHTML = `<span class="handling-option-text">${project ? `<b>${esc(project.name)}</b><small>${esc(project.cwd)}</small>` : `<b>${!c.list ? '正在读取项目…' : local ? '选择工作目录…' : '没有可选项目'}</b>`}</span>${icon('chevron')}`;
  field.title = project?.cwd || '';
  const note = $('#handling-project-note');
  note.textContent = c.error
    ? `读取 ${client} 项目失败：${c.error}`
    : !local && c.list && !c.list.length
      ? `请先在 ${client} 中添加项目。`
      : c.invalid;
  note.hidden = !note.textContent;
  note.classList.toggle('error-text', Boolean(note.textContent));
  const submit = $(c.precheck ? '#precheck-start' : '#dialog [data-handle="submit"]');
  submit.disabled = !project || Boolean(c.invalid);
  if (c.precheck) {
    $('#precheck-daily').parentElement.hidden = client === 'DSH' || Boolean(c.daily);
    submit.textContent = client === 'DSH' ? '打开DSH并复制' : '启动预研';
  }
}
async function beginHandling(id, quick = false) {
  const p = await rpc('handling_prepare', { task_id: id });
  const last = p.picks[0];
  const agent = p.connections.find((c) => last ? c.id === last.connection_id : c.driver === lastHandlingDriver) ?? p.connections[0];
  if (!agent) throw Error('请先在设置中添加可用的处置客户端');
  handlingChoices = p;
  await chooseHandlingConnection(agent.id);
  if (p !== handlingChoices) return;
  const project = handlingProject();
  if (quick && last && agent.id === last.connection_id && project && !p.error && !p.invalid &&
    (!p.suggested || p.suggested === project.id) && launcherIdentity(project.cwd) === launcherIdentity(last.cwd))
    return launchHandling(id, '');
  setModal(
    `<h2>AI一键处置</h2>${handlingFields}
    <div class="handling-fields"><label for="handling-instructions">补充说明</label>
      <textarea id="handling-instructions" maxlength="2000" placeholder="仅用于本次处置（可选）"></textarea></div>
    ${handlingFooter}<button data-action="close">取消</button>
      <button class="primary" data-handle="submit" data-task-id="${esc(id)}" disabled>启动处置</button></div>`,
  );
  syncHandlingStart();
}

// ---------------------------------------------------------------- actions

async function handlingKickoff(kickoff) {
  await copyText(kickoff);
  toast('已在 Codex 新建对话并填好第一句，按回车开始（第一句也已复制）');
}

const handlingField = (id, label) =>
  `<button type="button" class="handling-select" id="handling-${id}" data-handling-menu="${id}" aria-label="${label}" aria-haspopup="listbox" aria-expanded="false"></button>`;
const handlingFields = `<div class="handling-fields"><label for="handling-agent">Agent</label>${handlingField('agent', 'Agent')}
    <div id="handling-models" hidden>${handlingField('model', '模型')}${handlingField('effort', '推理强度')}</div></div>
  <div class="handling-fields"><label for="handling-project">项目</label>${handlingField('project', '项目')}</div>
  <p class="helper" id="handling-project-note" hidden></p>`;
const handlingFooter = `<pre id="handling-text" hidden></pre><div id="modal-error" class="error-box"></div>
  <div class="dialog-foot handling-foot">
    <button class="quiet" data-handle="preview" aria-expanded="false" aria-controls="handling-text">${icon('evidence')}预览提示词</button>`;

function precheckOptions() {
  const c = handlingChoices;
  return {
    connection_id: c.pick.connection,
    project: handlingProject(),
    model: c.pick.model, effort: c.pick.effort,
    focus: [...document.querySelectorAll('[data-precheck-focus]:checked')].map((e) => e.value),
    existing: $('#precheck-existing').checked,
    ignore_schedule: [...document.querySelectorAll('[data-precheck-ignore]:checked')].map((e) => e.value),
    instructions: $('#handling-instructions').value.trim(),
  };
}

function syncPrecheck(current) {
  const label = $('#precheck-label');
  const waiting = Boolean(current && current.waiting);
  if (label && label.classList.contains('listening') !== waiting) {
    label.textContent = waiting ? 'AI预研中' : '常驻预研';
    label.classList.toggle('listening', waiting);
  }
  const line = $('#precheck-status');
  if (!line) return;
  line.hidden = !current;
  $('#precheck-stop').hidden = !current;
  $('#precheck-open').hidden = !(current && current.can_open);
  $('#precheck-start').hidden = !handlingChoices.pick.connection || Boolean(current);
  $('#precheck-options').disabled = Boolean(handlingChoices.daily || current);
  if (current) {
    line.classList.toggle('listening', waiting);
    line.textContent = waiting ? '正在监听' : current.last ? '最近监听 ' + date(current.last) : '等待连接';
  }
}

async function showPrecheck() {
  const p = await rpc('precheck_prepare');
  const opts = p.options ?? { focus: taskFocusLabels.slice(0, 3), existing: true, ignore_schedule: [], instructions: '' };
  const c = p.connections.find((item) => item.id === opts.connection_id) ?? (p.daily ? null : p.connections[0]);
  const saved = c && c.id === opts.connection_id;
  handlingChoices = { ...p, precheck: true, pick: { connection: c ? c.id : '' },
    folder: saved && c.driver === 'opencode' && opts.project, suggested: saved && opts.project.id };
  const focus = taskFocusLabels.map((f) => `<label><input type="checkbox" data-precheck-focus value="${f}" ${opts.focus.includes(f) ? 'checked' : ''}><span>${f}</span></label>`).join('');
  const ignore = p.schedules.map((s) => `<label class="check"><input type="checkbox" data-precheck-ignore value="${esc(s.id)}" ${opts.ignore_schedule?.includes(s.id) ? 'checked' : ''}>${esc(s.title)}</label>`).join('');
  const schedule = p.daily ? `<div class="precheck-plan"><span>每个工作日 <b>${esc(p.at)}</b></span><span class="helper">${p.provider === 'codex' ? '在Codex确认' : 'OpenCode'}</span><button class="small" data-handle="precheck" data-op="disable">停用计划</button></div>` : '';
  setModal(`<div class="precheck-heading"><h2>常驻预研</h2><span class="helper" id="precheck-status" role="status"></span>
    <button class="small" id="precheck-open" data-handle="precheck" data-op="open">${icon('open')}打开会话</button><button class="small quiet" id="precheck-stop" data-handle="precheck" data-op="stop">停止本次</button></div>
    <fieldset id="precheck-options">
      ${c ? handlingFields : '<p class="helper">未配置客户端，可复制提示词到其他Agent。</p>'}
      <div class="precheck-focus" role="group" aria-label="事项范围"><span>事项范围</span>${focus}</div>
      <label class="precheck-plan" hidden><span>自动启动</span>每个工作日 ${esc(state.config.work_start)}<span class="helper">启动预研后生效</span><input type="checkbox" role="switch" id="precheck-daily" ${(p.auto ?? (p.daily !== false || p.provider === 'dsh')) ? 'checked' : ''}></label>
      <details><summary>更多设置</summary>
        <label class="check"><input type="checkbox" id="precheck-existing" ${opts.existing ? 'checked' : ''}>首次监听时包含已有事项</label>
        ${ignore ? '<div class="helper">排除以下定时事项</div>' + ignore : ''}
        <textarea id="handling-instructions" aria-label="预研补充要求" maxlength="2000" placeholder="补充要求（可选），例如优先核对责任人和截止时间">${esc(opts.instructions ?? '')}</textarea>
      </details>
    </fieldset>
    ${schedule}
    ${handlingFooter}
      <button data-handle="precheck" data-op="prompt" class="${c ? 'quiet' : 'primary'}" aria-label="复制提示词">${icon('copy')}${c ? '复制' : '复制提示词'}</button>
      <button data-action="close">关闭</button>
      <button id="precheck-start" class="primary" data-handle="precheck" data-op="start" disabled>启动预研</button></div>`);
  syncPrecheck(p.status);
  $('#precheck-options').oninput = () => { if (!$('#handling-text').hidden) $('[data-handle="preview"]').click(); };
  $('#precheck-daily').onchange = async function () {
    const checked = this.checked;
    await modalRequest(this, 'precheck_auto', { auto: checked }, () => { p.auto = checked; }, { lockForm: true });
    if (p.auto !== checked) this.checked = !checked;
  };
  if (saved && (p.status || p.daily)) {
    handlingChoices.list = [opts.project];
    handlingChoices.project = opts.project.id;
    restoreHandlingPick();
  } else if (c) await chooseHandlingConnection(c.id);
}

async function launchHandling(id, instructions) {
  const project = handlingProject(), { pick } = handlingChoices;
  const connection = handlingConnection(pick.connection);
  handlingChoices = null;
  handlingStarting.add(id);
  let v;
  try {
    v = await rpc('handling_start', {
      task_id: id, connection_id: pick.connection, cwd: project.cwd, project_name: project.name,
      instructions, model: pick.model, effort: pick.effort,
    });
  } finally {
    handlingStarting.delete(id);
    await refreshState(true);
  }
  if (v.kickoff) await handlingKickoff(v.kickoff);
  else if (connection.driver === 'opencode') toast('已在OpenCode发起处置');
  else toast(`已开始，首轮结束后会提醒，再到${handlingClient(connection)}中继续`);
}

const handlingActions = {
  async preview(_, button) {
    const preview = $('#handling-text');
    preview.hidden = !preview.hidden;
    button.setAttribute('aria-expanded', String(!preview.hidden));
    if (!preview.hidden)
      preview.textContent = handlingChoices.precheck ? await rpc('precheck_prompt', precheckOptions()) : handlingChoices.prompt;
  },
  async precheck(_, button) {
    const op = button.dataset.op;
    if (!op) return showPrecheck();
    const options = precheckOptions();
    const params = op === 'start' ? { options, daily: handlingConnection(options.connection_id).driver !== 'dsh' && $('#precheck-daily').checked } : op === 'prompt' ? options : {};
    await modalRequest(button, 'precheck_' + op, params, async (v) => {
      if (op === 'prompt') {
        if (!await copyText(v)) throw Error('复制失败，请点“预览提示词”手动复制');
        return toast('完整提示词已复制，请粘贴到本机Agent');
      }
      if (op === 'open') return;
      if (op !== 'start') {
        if (op === 'disable' && handlingChoices.provider === 'codex') toast('已停止接收定时启动，请在Codex移除对应任务');
        return showPrecheck();
      }
      closeModal();
      if (v && v.kickoff) await handlingKickoff(v.kickoff);
      else if (v && v.paste) toast(await copyText(v.paste) ? '已复制提示词，请在DSH对应项目中粘贴并发送' : '复制失败，请重新复制提示词');
      else toast('已在OpenCode发起预研');
    }, { lockForm: true, label: op === 'start' ? '正在启动…' : '' });
  },
  async folder() {
    const c = handlingChoices, id = c.pick.connection;
    const project = handlingProject();
    const cwd = await rpc('pick', { type: 'directory', kind: '工作目录', default_path: project ? project.cwd : '' });
    if (!cwd || c !== handlingChoices || c.pick.connection !== id) return;
    const parts = cwd.replaceAll('\\', '/').split('/').filter(Boolean);
    selectHandlingFolder(c, { id: cwd, cwd, name: parts.at(-1) ?? cwd });
    restoreHandlingPick();
  },
  async start(id) {
    const r = taskRun(id);
    if (handlingStarting.has(id) || r?.status === 'running')
      return toast(r?.thread_id && r.driver === 'dsh' ? 'DSH 正在执行首轮，完成后即可继续' : '正在启动处置，请稍候');
    if (r && (r.thread_id || r.status === 'waiting')) {
      const v = await rpc('handling_open', { run_id: r.id });
      if (v && v.kickoff) await handlingKickoff(v.kickoff);
      else if (v && v.hint) toast(v.hint);
      return;
    }
    return beginHandling(id, true);
  },
  restart: (id) => beginHandling(id),
  async submit(id) {
    const instructions = $('#handling-instructions').value;
    closeModal();
    return launchHandling(id, instructions);
  },
};
document.addEventListener('click', async (e) => {
  const b = e.target.closest('[data-handle]');
  if (!b) return;
  const html = b.innerHTML;
  b.disabled = true;
  try {
    await handlingActions[b.dataset.handle](b.dataset.taskId || selected, b);
  } catch (error) {
    if ($('#modal-error') && !$('#overlay').hidden) $('#modal-error').textContent = error.message;
    else toast(error.message);
  } finally {
    if (b.isConnected) {
      b.disabled = false;
      b.innerHTML = html;
    }
  }
});
