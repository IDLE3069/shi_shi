// The reader and the editor share a CommonMark schema. Only DOM nodes from this schema reach the page.
const taskMarkdown = (() => {
  const base = PM.defaultMarkdownParser;
  const tokenizer = base.tokenizer;
  const webLink = (url) => /^https?:\/\/[^\s]+$/i.test(url) && URL.canParse(url);
  const { nodes, marks } = PM.schema.spec;
  const schema = new PM.Schema({
    nodes: nodes
      .update('image', { ...nodes.get('image'), toDOM: (node) => ['span', node.attrs.alt ?? '图片'] })
      .addToEnd('section', {
        group: 'block',
        attrs: { raw: {} },
        selectable: false,
        isolating: true,
        toDOM({ attrs }) {
          const box = document.createElement('div');
          box.className = 'md-section';
          box.dataset.mdSection = attrs.raw.slice(5, attrs.raw.indexOf(':start -->'));
          const body = attrs.raw.slice(attrs.raw.indexOf('\n') + 1, attrs.raw.lastIndexOf('\n'));
          box.append(dom.serializeFragment(parser.parse(body, { section: true }).content));
          return box;
        },
      }),
    marks: marks.update('link', {
      ...marks.get('link'),
      toDOM: ({ attrs }) => webLink(attrs.href) ? ['a', { href: attrs.href, title: attrs.href }, 0] : ['span', 0],
    }),
  });
  // The CLI owns paired blocks. Recognize them at block boundaries so fenced examples remain literal.
  tokenizer.block.ruler.before('paragraph', 'section', (state, line, end, silent) => {
    if (state.env.section || state.level || state.sCount[line] !== 0) return false;
    const first = state.bMarks[line];
    const start = /^<!-- ([\w.:-]{1,64}):start -->$/.exec(state.src.slice(first, state.eMarks[line]));
    if (!start || start[1].includes('--')) return false;
    const close = '<!-- ' + start[1] + ':end -->';
    for (let i = line + 1; i < end; i++) {
      if (state.src.slice(state.bMarks[i], state.eMarks[i]) !== close) continue;
      if (!silent) {
        state.push('section', '', 0).content = state.src.slice(first, state.eMarks[i]);
        state.line = i + 1;
      }
      return true;
    }
    return false;
  }, { alt: ['paragraph'] });
  const parser = new PM.MarkdownParser(schema, tokenizer, {
    ...base.tokens,
    softbreak: { node: 'hard_break' },
    section: { node: 'section', getAttrs: (token) => ({ raw: token.content }) },
  });
  const dom = PM.DOMSerializer.fromSchema(schema);
  const serializer = new PM.MarkdownSerializer({
    ...PM.defaultMarkdownSerializer.nodes,
    section(state, node) {
      state.write(node.attrs.raw);
      state.closeBlock(node);
    },
  }, PM.defaultMarkdownSerializer.marks);

  function render(text, plain = false) {
    const body = document.createElement('div');
    body.className = 'description md-body';
    body.append(dom.serializeFragment(parser.parse(text).content));
    if (plain) {
      for (const line of body.querySelectorAll('p,h1,h2,h3,h4,h5,h6,pre,br')) line.after(' ');
      return body.textContent.trim();
    }
    return body.outerHTML;
  }

  document.addEventListener('click', (event) => {
    const link = event.target.closest('.md-body a');
    if (!link) return;
    event.preventDefault();
    if (!link.closest('task-markdown')) void rpc('open_link', { url: link.href }).catch((e) => toast(e.message));
  });

  const n = schema.nodes, m = schema.marks;
  const actions = {
    strong: PM.toggleMark(m.strong),
    em: PM.toggleMark(m.em),
    code: PM.toggleMark(m.code),
    undo: PM.undo,
    redo: PM.redo,
    horizontal_rule: (state, dispatch) => dispatch(state.tr.replaceSelectionWith(n.horizontal_rule.create())),
  };
  const glyphs = [
    ['strong', '加粗 (Ctrl+B)', '<b>B</b>'],
    ['em', '斜体 (Ctrl+I)', '<i>I</i>'],
    ['code', '行内代码 (Ctrl+E)', 'M7 5 2 10l5 5m6-10 5 5-5 5M12 3 8 17'],
    ['link', '链接 (Ctrl+K)', 'M8 12l4-4m-5 0-2 2a3.54 3.54 0 0 0 5 5l2-2m-4-6 2-2a3.54 3.54 0 1 1 5 5l-2 2'],
    ['bullet_list', '无序列表', 'M3 5h.5M3 10h.5M3 15h.5M7 5h10M7 10h10M7 15h10'],
    ['ordered_list', '有序列表', 'M2 4l1.5-1v5M2 12a1.6 1.6 0 1 1 2.5 1.3L2 16h3M8 5h9M8 14h9'],
    ['blockquote', '引用', 'M4 4v12M8 6h9M8 10h9M8 14h6'],
    ['horizontal_rule', '分隔线', 'M3 10h14'],
    ['undo', '撤销 (Ctrl+Z)', 'M7 4 3 8l4 4M3 8h9a4 4 0 0 1 0 8H9'],
    ['redo', '重做 (Ctrl+Y)', 'M13 4l4 4-4 4m4-4H8a4 4 0 0 0 0 8h3'],
  ];
  const buttons = glyphs.map(([name, label, symbol]) => {
    const glyph = symbol.startsWith('M') ? '<svg viewBox="0 0 20 20"><path d="' + symbol + '"/></svg>' : symbol;
    return '<button type="button" class="quiet" data-md="' + name + '" title="' + label + '" aria-label="' + label + '">' + glyph + '</button>';
  }).join('');
  const blocks = { paragraph: '正文', 1: '标题 1', 2: '标题 2', 3: '标题 3', code_block: '代码块' };
  const toolbar = '<div class="md-tools" role="toolbar" aria-label="描述格式"><select aria-label="段落格式">' +
    ['paragraph', '1', '2', '3', 'code_block'].map((key) => '<option value="' + key + '">' + blocks[key] + '</option>').join('') +
    '</select>' + buttons + '<button type="button" data-md="source" class="quiet">源码</button></div>' +
    '<div class="md-link" hidden><input type="url" placeholder="https://" aria-label="链接地址" required pattern="https?://.+" />' +
    '<button type="button" class="small" data-md="apply">应用</button><button type="button" class="small quiet" data-md="remove">移除</button><button type="button" class="small quiet" data-md="cancel">取消</button></div>';
  const keys = PM.keymap({
    'Mod-b': actions.strong,
    'Mod-i': actions.em,
    'Mod-e': actions.code,
    'Mod-z': PM.undo,
    'Mod-y': PM.redo,
    'Shift-Mod-z': PM.redo,
    Enter: PM.splitListItem(n.list_item),
    'Shift-Enter': PM.chainCommands(PM.exitCode, (state, dispatch) => {
      dispatch(state.tr.replaceSelectionWith(n.hard_break.create()).scrollIntoView());
      return true;
    }),
    Backspace: PM.undoInputRule,
    Tab: PM.sinkListItem(n.list_item),
    'Shift-Tab': PM.liftListItem(n.list_item),
  });
  const rules = PM.inputRules({ rules: [
    PM.textblockTypeInputRule(/^(#{1,3})\s$/, n.heading, (match) => ({ level: match[1].length })),
    PM.textblockTypeInputRule(/^\x60\x60\x60$/, n.code_block),
    PM.wrappingInputRule(/^>\s$/, n.blockquote),
    PM.wrappingInputRule(/^[-*+]\s$/, n.bullet_list),
    PM.wrappingInputRule(/^(\d+)\.\s$/, n.ordered_list, (match) => ({ order: Number(match[1]) })),
  ] });

  function sections(doc) {
    const blocks = [];
    doc.forEach((node) => {
      if (node.type === n.section) blocks.push(node.attrs.raw);
    });
    return blocks;
  }

  customElements.define('task-markdown', class extends HTMLElement {
    connectedCallback() {
      if (!this.source) {
        this.source = this.querySelector('textarea');
        this.insertAdjacentHTML('afterbegin', toolbar);
        this.format = this.querySelector('select');
        this.link = this.querySelector('.md-link');
        this.url = this.link.querySelector('input');
        this.format.onchange = () => {
          const type = this.format.value;
          this.run(PM.setBlockType(n[type] ?? n.heading, { level: Number(type) }));
        };
        this.onmousedown = (event) => {
          if (event.target.closest('button')) event.preventDefault();
        };
        this.onclick = (event) => {
          const button = event.target.closest('[data-md]');
          if (button) this.activate(button.dataset.md);
        };
        this.onkeydown = (event) => {
          if (event.isComposing) return;
          if (event.target === this.url && ['Escape', 'Enter'].includes(event.key)) {
            event.preventDefault();
            event.stopPropagation();
            this.activate(event.key === 'Enter' ? 'apply' : 'cancel');
          }
          if (event.ctrlKey && event.key.toLowerCase() === 'k' && this.source.hidden) {
            event.preventDefault();
            this.activate('link');
          }
        };
      }
      if (!this.closest('#s-task[hidden]') && this.source.hidden) this.edit();
    }

    disconnectedCallback() {
      if (this.view) this.finish();
    }

    finish() {
      this.source.value = this.value;
      this.view.destroy();
      this.view = null;
    }

    get value() {
      if (!this.view || !this.source.hidden || this.view.state.doc.eq(this.initial)) return this.source.value;
      return serializer.serialize(this.view.state.doc);
    }

    edit() {
      const doc = parser.parse(this.source.value);
      const protectedBlocks = sections(doc);
      const plugins = [rules, keys, PM.keymap(PM.baseKeymap), PM.history()];
      if (protectedBlocks.length) {
        plugins.push(new PM.Plugin({
          filterTransaction(tr) {
            if (!tr.docChanged) return true;
            const next = sections(tr.doc);
            return next.length === protectedBlocks.length && next.every((raw, i) => raw === protectedBlocks[i]);
          },
        }));
      }
      this.initial = doc.firstChild.type === n.section
        ? n.doc.create(null, doc.content.addToStart(n.paragraph.create())) : doc;
      const state = PM.EditorState.create({ doc: this.initial, plugins });
      this.view = new PM.EditorView(this, {
        state,
        attributes: { class: 'md-body', role: 'textbox', 'aria-label': '事项描述', 'aria-multiline': 'true', spellcheck: 'false' },
        handleDOMEvents: {
          paste(view, event) {
            if (view.state.selection.$from.parent.type === n.code_block) return false;
            const text = event.clipboardData.getData('text/plain');
            event.preventDefault();
            if (text) view.dispatch(view.state.tr.replaceSelection(PM.Slice.maxOpen(parser.parse(text, { section: true }).content)));
            return true;
          },
        },
        dispatchTransaction: (tr) => {
          this.view.updateState(this.view.state.apply(tr));
          this.sync();
        },
      });
      for (const block of this.querySelectorAll('.md-section')) block.title = '由外部工具回写，可在源码中编辑';
      this.sync();
    }

    sync() {
      const { selection, storedMarks } = this.view.state, pos = selection.$from;
      const marks = storedMarks ?? pos.marks();
      this.querySelector('[data-md="undo"]').disabled = !PM.undo(this.view.state);
      this.querySelector('[data-md="redo"]').disabled = !PM.redo(this.view.state);
      this.format.value = pos.parent.type === n.heading ? Math.min(pos.parent.attrs.level, 3) : pos.parent.type.name;
      for (const button of this.querySelectorAll('.md-tools button')) {
        const type = button.dataset.md;
        if (m[type]) {
          const active = selection.empty
            ? m[type].isInSet(marks)
            : this.view.state.doc.rangeHasMark(selection.from, selection.to, m[type]);
          button.setAttribute('aria-pressed', Boolean(active));
        }
        if (['bullet_list', 'ordered_list', 'blockquote'].includes(type)) {
          button.setAttribute('aria-pressed', this.inside(n[type]));
        }
      }
    }

    inside(type) {
      const pos = this.view.state.selection.$from;
      for (let i = pos.depth; i > 0; i--) if (pos.node(i).type === type) return true;
      return false;
    }

    run(command) {
      command(this.view.state, this.view.dispatch);
      this.view.focus();
    }

    activate(name) {
      if (name === 'source') {
        const rich = this.source.hidden;
        this.link.hidden = true;
        if (rich) this.finish();
        else this.edit();
        this.source.hidden = !rich;
        this.querySelector('[data-md="source"]').textContent = rich ? '富文本' : '源码';
        this.format.parentElement.classList.toggle('source-mode', rich);
        if (rich) this.source.focus();
        else this.view.focus();
        return;
      }
      if (name === 'link') {
        const state = this.view.state;
        const { $from, from, to } = state.selection;
        const link = m.link.isInSet($from.nodeAfter ? $from.nodeAfter.marks : $from.marks());
        this.linkRange = { from, to };
        if (link && state.selection.empty) {
          const at = $from.parent.childAfter($from.parentOffset);
          this.linkRange.from = $from.start() + at.offset;
          this.linkRange.to = this.linkRange.from + at.node.nodeSize;
        }
        this.link.hidden = false;
        this.url.setCustomValidity('');
        this.url.value = link ? link.attrs.href : '';
        this.link.querySelector('[data-md="remove"]').hidden = !link;
        this.url.focus();
        return;
      }
      if (name === 'apply') {
        const href = this.url.value.trim();
        this.url.setCustomValidity(webLink(href) ? '' : '请输入有效的HTTP或HTTPS链接');
        if (!this.url.reportValidity()) return;
        const { tr } = this.view.state;
        const { from, to } = this.linkRange;
        const mark = m.link.create({ href: new URL(href).href });
        if (from === to) tr.replaceSelectionWith(schema.text(href, [mark]), false);
        else tr.addMark(from, to, mark);
        this.view.dispatch(tr);
        name = 'cancel';
      }
      if (name === 'remove') {
        this.view.dispatch(this.view.state.tr.removeMark(this.linkRange.from, this.linkRange.to, m.link));
        name = 'cancel';
      }
      if (name === 'cancel') {
        this.link.hidden = true;
        this.view.focus();
      } else if (name === 'blockquote') this.run(this.inside(n.blockquote) ? PM.lift : PM.wrapIn(n.blockquote));
      else if (name.endsWith('_list')) this.run(this.inside(n[name]) ? PM.liftListItem(n.list_item) : PM.wrapInList(n[name]));
      else this.run(actions[name]);
    }
  });
  return render;
})();
