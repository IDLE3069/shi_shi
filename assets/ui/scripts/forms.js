function periodFields(period, manual) {
  const [amount, unit] = period.split(':');
  return `<div class="form-group"><label for="r-window">统计时段</label><div class="row">
    <select id="r-window"><option value="rolling">最近</option><option value="previous" ${amount === 'previous' ? 'selected' : ''}>上一个自然周期</option>${manual ? '<option value="dates">指定日期</option>' : ''}</select>
    <input id="r-count" type="number" min="1" max="3650" value="${amount === 'previous' ? 1 : esc(amount)}" ${amount === 'previous' ? 'hidden' : ''} aria-label="周期数">
    <select id="r-unit" aria-label="统计单位">${Object.entries({day:'天',week:'周',month:'月',year:'年'}).map(([k,v]) => `<option value="${k}" ${k === unit ? 'selected' : ''}>${v}</option>`).join('')}</select>
  </div></div>${manual ? '<div id="r-dates" class="row" hidden><label>从 <input id="r-from" type="date" aria-label="统计开始日期"></label><label>至 <input id="r-to" type="date" aria-label="统计结束日期"></label></div>' : ''}`;
}
function readPeriod() {
  return ($('#r-window').value === 'previous' ? 'previous' : $('#r-count').value) + ':' + $('#r-unit').value;
}
let modalSchedule = null;
const scheduleSaving = new Set(),
  scheduleSaveErrors = new Map();
async function toggleSchedule(id) {
  if (scheduleSaving.has(id)) return;
  const s = state.schedules.find((s) => s.id === id);
  if (!s) return;
  scheduleSaving.add(id);
  scheduleSaveErrors.delete(id);
  renderSchedules();
  try {
    const saved = await rpc('schedule_edit', { schedule: { ...s, enabled: !s.enabled } });
    const index = state.schedules.findIndex((s) => s.id === id);
    if (saved?.id === id && index >= 0 && saved.updated >= state.schedules[index].updated)
      state.schedules[index] = { ...state.schedules[index], ...saved };
    await refreshState(true);
  } catch (error) {
    scheduleSaveErrors.set(id, error.message);
  } finally {
    scheduleSaving.delete(id);
    if (page === 'schedules') renderSchedules();
  }
}
const weekdayNames = ['一', '二', '三', '四', '五', '六', '日'];
function scheduleLabel(s) {
  return (
    (s.frequency === 'monthly' ? '每月' + s.month_day + '日' : s.frequency === 'daily' ? '每日' : '每周' + (s.weekdays || []).map((d) => weekdayNames[d - 1]).join('、')) +
    ' · ' +
    s.time
  );
}
function renderSchedules() {
  const schedules = state.schedules || [];
  setHtml(
    '#view',
    `<div class="page schedule-page">${reviewTabs()}<div class="schedule-intro">定时生成${help('应用运行时生效；重新打开只补当天已到点的事项，不补往日。')}</div>${schedules.length ? schedules.map((s) => `<article class="schedule-card ${s.enabled ? '' : 'paused'}"><div class="schedule-heading"><h2>${esc(s.title)}</h2><button class="mini-switch schedule-switch ${s.enabled ? 'on' : ''}" role="switch" aria-label="${esc(s.title)}：${s.enabled ? '暂停' : '启用'}定时生成" aria-checked="${!!s.enabled}" aria-busy="${scheduleSaving.has(s.id)}" title="${scheduleSaving.has(s.id) ? '正在保存…' : s.enabled ? '已启用，点击暂停' : '已暂停，点击启用'}" data-schedule-toggle="${s.id}" ${scheduleSaving.has(s.id) ? 'disabled' : ''}><i></i></button></div><div class="schedule-timing">${s.report_period ? '生成报表 · ' : '生成事项 · '}${esc(scheduleLabel(s))} </div>${s.description ? `${taskMarkdown(s.description)}` : ''}<div class="row">${extraTagBadges(s)}</div><div class="helper" style="margin-top:10px">${s.enabled ? (s.next_at ? '下次生成 ' + esc(date(s.next_at)) : '等待下次生成时间') : '暂停期间不生成事项'}${s.last_generated_on ? ' · 上次生成 ' + esc(s.last_generated_on) : ''}</div><div class="schedule-actions"><button data-schedule-edit="${s.id}">编辑</button><button class="quiet" data-schedule-remove="${s.id}">删除</button></div>${scheduleSaveErrors.has(s.id) ? `<p class="schedule-save-error error-box" role="alert">${esc(scheduleSaveErrors.get(s.id))}<button class="quiet" data-schedule-toggle="${s.id}">重试</button></p>` : ''}</article>`).join('') : empty('暂无定时事项', '自己填写规则，或输入“每个工作日 9:00 整理本周计划”。', '<button class="primary" data-action="new-schedule">新建定时事项</button>')}</div>`,
  );
}
function scheduleForm(
  s = {
    title: '',
    description: '',
    frequency: 'daily',
    month_day: 1,
    report_period: '',
    weekdays: [1],
    time: '09:00',
    tags: [],
    enabled: true,
  },
  natural = '',
) {
  modalSchedule = structuredClone(s);
  setModal(
    `<div class="schedule-form"><h2>${s.id ? '编辑定时事项' : '新建定时事项'}</h2>
      <div class="row compact-fields">
        <div class="form-group"><label for="s-kind">生成内容</label><select id="s-kind"><option value="task">事项</option><option value="report" ${s.report_period ? 'selected' : ''}>报表</option></select></div>
        <div id="s-report" ${s.report_period ? '' : 'hidden'}>${periodFields(s.report_period ? s.report_period : '1:day', false)}</div>
      </div><div class="schedule-natural"><label for="schedule-natural">一句话填写</label><textarea id="schedule-natural" maxlength="6000" placeholder="例如：每个工作日早上9点整理本周计划；或每周五下午3点准备发布">${esc(natural)}</textarea><button data-action="format-schedule">用一句话填写表单</button><div class="helper">由所选 AI 接入整理，填好后可修改并保存。</div></div><div class="form-group"><label for="s-title">名称</label><input id="s-title" maxlength="200" value="${esc(s.title)}" placeholder="例如：整理本周计划"></div>
      <div class="row compact-fields">
        <div class="form-group"><label for="s-frequency">重复频率</label><div class="row">
          <select id="s-frequency"><option value="daily" ${s.frequency === 'daily' ? 'selected' : ''}>每日</option><option value="weekly" ${s.frequency === 'weekly' ? 'selected' : ''}>每周</option><option value="monthly" ${s.frequency === 'monthly' ? 'selected' : ''}>每月</option></select>
          <span id="s-month-group" class="row" ${s.frequency === 'monthly' ? '' : 'hidden'}><input id="s-month" type="number" min="1" max="31" aria-label="每月日期" value="${esc(s.month_day)}">日${help('当月没有这个日期时，在该月最后一天生成。')}</span>
        </div></div>
        <div class="form-group"><label for="s-time">生成时间</label><input id="s-time" type="time" value="${esc(s.time)}"></div>
      </div><div class="form-group" id="s-weekday-group" ${s.frequency === 'weekly' ? '' : 'hidden'}><label>重复星期（可多选）</label><div class="weekdays">${weekdayNames.map((d, i) => `<label><input type="checkbox" name="s-weekday" value="${i + 1}" ${(s.weekdays || []).includes(i + 1) ? 'checked' : ''}>周${d}</label>`).join('')}</div></div><div id="s-task" ${s.report_period ? 'hidden' : ''}><div class="form-group"><label>事项描述（可选）</label><task-markdown id="s-description"><textarea aria-label="事项描述源码" maxlength="6000" hidden>\n${esc(s.description)}</textarea></task-markdown></div>${taskTagEditor(s)}</div><label class="check"><input id="s-enabled" type="checkbox" ${s.enabled ? 'checked' : ''}>启用此定时事项</label><div class="helper">新建、修改时间或重新启用后，从下一个到点时间开始；同一规则每天最多生成一次。编辑或删除规则不会改动已生成事项。</div><div id="modal-error" class="error-box"></div><div class="dialog-foot"><button data-action="close">取消</button><button class="primary" data-action="save-schedule">保存定时事项</button></div></div>`,
  );
  $('#s-title').focus();
}
// Textareas normalize CRLF even when the user only edited the title.
function readDescription(id, original) {
  const value = $(id).value;
  return value === original.replace(/\r\n?/g, '\n') ? original : value;
}
function readScheduleForm() {
  return {
    ...modalSchedule,
    title: $('#s-title').value,
    description: readDescription('#s-description', modalSchedule.description),
    frequency: $('#s-frequency').value,
    month_day: Number($('#s-month').value),
    report_period: $('#s-kind').value === 'report' ? readPeriod() : '',
    weekdays:
      $('#s-frequency').value === 'weekly'
        ? [...document.querySelectorAll('[name="s-weekday"]:checked')].map((el) => Number(el.value))
        : [],
    time: $('#s-time').value,
    tags: readTaskTags(),
    enabled: $('#s-enabled').checked,
  };
}
document.addEventListener('change', (e) => {
  if (e.target.id === 's-kind') {
    $('#s-report').hidden = e.target.value !== 'report';
    $('#s-task').hidden = e.target.value === 'report';
    const description = $('#s-description');
    if (e.target.value === 'task' && !description.view && description.source.hidden) description.edit();
  }
  if (e.target.id === 'r-window') {
    $('#r-count').hidden = e.target.value !== 'rolling';
    $('#r-unit').hidden = e.target.value === 'dates';
    if ($('#r-dates')) $('#r-dates').hidden = e.target.value !== 'dates';
  }
  if (e.target.id === 's-frequency') $('#s-month-group').hidden = e.target.value !== 'monthly';
  if (e.target.id === 's-frequency') $('#s-weekday-group').hidden = e.target.value !== 'weekly';
});
function newModal(text = '', sources = []) {
  manualSources = sources;
  modalTask = null;
  setModal(
    `<h2>新建事项</h2><div class="subtitle">描述需要做的事情，所选 AI 仅整理成事项字段。</div><div class="form-group"><textarea id="natural-input" placeholder="例如：明天下午前确认测试环境的接口格式，先等测试补充样例。">${esc(text)}</textarea></div><div class="helper">不会执行任务、排查问题或读取额外资料。会在后台生成并直接保存，你可以随时修改。一句话可建立多条事项。</div><div id="modal-error" class="error-box"></div><div class="dialog-foot"><button data-action="close">取消</button><button data-action="manual-form">手动填写</button><button class="primary" data-action="format-new">整理成事项</button></div>`,
  );
}
function formModal(t) {
  modalTask = structuredClone(t);
  delete modalTask.ai_precheck;
  setModal(
    `<h2>${t.id ? '编辑事项' : '新建事项'}</h2>${t.id ? `<div class="schedule-natural"><label for="edit-instruction">一句话修改</label><textarea id="edit-instruction" maxlength="6000" rows="3" placeholder="例如：问题已定位，现在等测试验证，优先级改为高，截止时间延到明天17点。"></textarea><button data-action="ai-edit-task">AI 分析并更新</button><div id="edit-ai-progress" class="helper" hidden></div>${help('仅修改当前事项，未涉及的内容保留；下方仍可手动编辑。')}</div>` : ''}<div class="form-group"><label>标题</label><input id="f-title" value="${esc(t.title)}"></div><div class="form-group"><label>描述</label><task-markdown id="f-description"><textarea aria-label="事项描述源码" hidden>\n${esc(t.description)}</textarea></task-markdown></div>${taskTagEditor(t, true)}<div class="form-group"><label>状态</label><input id="f-status" type="hidden" value="${esc(t.status || '待处理')}"><div class="task-status-choices" role="radiogroup" aria-label="状态">${['待处理', '处理中', '已完成', '无需处理', '已取消'].map((p) => `<button type="button" role="radio" aria-checked="${p === (t.status || '待处理')}" tabindex="${p === (t.status || '待处理') ? 0 : -1}" data-task-status-value="${p}">${p}</button>`).join('')}</div></div><details class="task-other-settings" ${t.id && (t.due || t.blocker?.trim() || t.waiting_for?.trim()) ? 'open' : ''}><summary>其他设置</summary><div class="form-group"><label>截止时间</label><input id="f-due" type="datetime-local" value="${esc(localDue(t.due))}"></div><div class="form-group"><label>阻塞点</label><input id="f-blocker" value="${esc(t.blocker)}"></div><div class="form-group"><label>等待谁</label><input id="f-wait" value="${esc(t.waiting_for)}"></div></details><div id="modal-error" class="error-box"></div><div class="dialog-foot"><button data-action="close">取消</button><button class="primary" data-action="save-task">保存事项</button></div>`,
  );
}
function readTaskForm() {
  return {
    ...modalTask,
    tags: readTaskTags(),
    title: $('#f-title').value,
    description: readDescription('#f-description', modalTask.description),
    status: $('#f-status').value,
    due: $('#f-due').value ? $('#f-due').value + ':00+08:00' : '',
    follow_deadline: true,
    blocker: $('#f-blocker').value,
    waiting_for: $('#f-wait').value,
  };
}
function blankTask() {
  return {
    title: '',
    description: '',
    tags: [],
    status: '待处理',
    blocker: '',
    waiting_for: '',
    due: '',
    evidence: { direct: manualSources, background: [], completion: [] },
    updated: 0,
    follow_deadline: true,
  };
}
document.addEventListener('input', (e) => {
  if (e.target.id === 'backlog-hours') {
    backlogPreview = null;
    $('#backlog-apply').disabled = true;
    $('#backlog-count').textContent = '正在计算…';
    clearTimeout(backlogTimer);
    backlogTimer = setTimeout(() => previewBacklog().catch((e) => toast(e.message)), 300);
  }
  if (page === 'settings' && e.target.id.startsWith('cfg-')) settingsDirty = true;
  if (e.target.id === 'task-search') {
    query = e.target.value;
    const pos = e.target.selectionStart;
    renderTasks();
    $('#task-search').focus();
    $('#task-search').setSelectionRange(pos, pos);
  }
  if (e.target.id === 'inbox-search' && !e.isComposing) {
    inboxQuery = e.target.value;
    renderInbox();
  }
});

document.addEventListener('keydown', (e) => {
  const group = e.target.closest('.task-status-choices');
  if (!group || !['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(e.key)) return;
  e.preventDefault();
  const buttons = [...group.querySelectorAll('button')],
    index = buttons.indexOf(e.target);
  const next =
    e.key === 'Home'
      ? 0
      : e.key === 'End'
        ? buttons.length - 1
        : (index + (['ArrowLeft', 'ArrowUp'].includes(e.key) ? -1 : 1) + buttons.length) % buttons.length;
  buttons[next].click();
  buttons[next].focus();
});

// The running one-sentence edit of the open task: its progress and a stop
// button (edits run beside the analysis, so the status bar does not show them).
function syncEditProgress() {
  const host = $('#edit-ai-progress');
  if (!host) return;
  const e = (state?.ai_edits || []).find((e) => e.task === modalTask?.id);
  const html = e
    ? `${esc(e.cancelling ? '正在停止…' : e.progress || '正在分析')} · 已用 ${Math.max(0, Math.floor((Date.now() - e.started) / 1000))} 秒 <button class="quiet" data-action="ai-interrupt" data-request-id="${esc(e.request_id)}" ${e.cancelling ? 'disabled' : ''}>停止</button>`
    : '';
  host.hidden = !e;
  if (host.dataset.html !== html) {
    host.dataset.html = html;
    host.innerHTML = html;
  }
}
