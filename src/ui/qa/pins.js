pins => {
  window.__loccleClearPins?.();
  if (!pins.length || !document.body) return;

  const layer = document.createElement('div');
  layer.style.cssText = 'all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483646;overflow:hidden';
  const shadow = layer.attachShadow({ mode: 'closed' });

  const style = document.createElement('style');
  style.textContent = `
    * { box-sizing: border-box; font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
    .pin {
      all: unset; position: absolute; pointer-events: auto; cursor: pointer;
      background: #6155cc; color: #ffffff; font-size: 11px; font-weight: 600;
      line-height: 20px; text-align: center; min-width: 20px; height: 20px;
      padding: 0 5px; border-radius: 999px; border: 1.5px solid #ffffff;
      box-shadow: 0 2px 6px rgba(36, 37, 50, 0.25);
      transition: transform 0.1s ease, background 0.1s ease;
    }
    .pin:hover { background: #5146b8; transform: scale(1.1); }
    .backdrop {
      position: fixed; inset: 0; pointer-events: auto; background: transparent;
    }
    .card {
      position: fixed; pointer-events: auto; width: min(310px, calc(100vw - 16px));
      background: #ffffff; color: #242532; border: 1px solid #d5d4e3;
      border-radius: 10px; padding: 10px;
      box-shadow: 0 12px 32px rgba(24, 26, 40, 0.18), 0 2px 6px rgba(24, 26, 40, 0.08);
      margin: 0;
    }
    .card:popover-open { display: block; }
    .head {
      display: flex; align-items: center; justify-content: space-between;
      gap: 8px; margin-bottom: 8px;
    }
    .badge {
      font-size: 11px; font-weight: 600; color: #6155cc;
      background: #ebe9fc; padding: 2px 7px; border-radius: 999px;
      overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
    }
    .close {
      all: unset; cursor: pointer; width: 20px; height: 20px; border-radius: 5px;
      display: inline-flex; align-items: center; justify-content: center;
      color: #6b7081; font-size: 14px; flex: none;
    }
    .close:hover { background: #f2f2f8; color: #242532; }
    textarea {
      width: 100%; min-height: 64px; max-height: 150px; resize: vertical;
      border: 1px solid #d5d4e3; border-radius: 7px; padding: 7px 9px;
      font-size: 12.5px; line-height: 1.45; color: #242532; background: #fafafd;
      outline: none;
    }
    textarea:focus { border-color: #6155cc; background: #ffffff; }
    .foot {
      display: flex; align-items: center; justify-content: space-between;
      gap: 6px; margin-top: 8px;
    }
    .actions { display: flex; gap: 6px; }
    .btn {
      border: 1px solid #e5e6ec; background: #ffffff; color: #242532;
      border-radius: 6px; padding: 4px 10px; font-size: 12px; font-weight: 500;
      cursor: pointer;
    }
    .btn:hover { background: #f3f3f8; }
    .btn.danger { color: #b91c1c; border-color: #fecaca; background: #fff5f5; }
    .btn.danger:hover { background: #fee2e2; }
    .btn.primary { border-color: #6155cc; background: #6155cc; color: #ffffff; }
    .btn.primary:hover { background: #5146b8; }
  `;
  shadow.append(style);

  let editorWrap = null;
  let editorCard = null;
  const closeEditor = () => {
    if (editorCard && typeof editorCard.hidePopover === 'function') {
      try { editorCard.hidePopover(); } catch {}
    }
    editorWrap?.remove();
    editorWrap = null;
    editorCard = null;
  };

  const openEditor = (item, anchorEl) => {
    closeEditor();
    const wrap = document.createElement('div');
    const backdrop = document.createElement('div');
    backdrop.className = 'backdrop';
    const card = document.createElement('div');
    card.className = 'card';
    if ('popover' in HTMLElement.prototype) {
      card.setAttribute('popover', 'manual');
    }

    const head = document.createElement('div');
    head.className = 'head';
    const badge = document.createElement('span');
    badge.className = 'badge';
    badge.textContent = `#${item.number} · ${item.header}`;
    const closeBtn = document.createElement('button');
    closeBtn.className = 'close';
    closeBtn.type = 'button';
    closeBtn.textContent = '×';
    head.append(badge, closeBtn);

    const area = document.createElement('textarea');
    area.placeholder = 'Add a note for this element…';
    area.value = item.comment || '';

    const foot = document.createElement('div');
    foot.className = 'foot';
    const deleteBtn = document.createElement('button');
    deleteBtn.className = 'btn danger';
    deleteBtn.type = 'button';
    deleteBtn.textContent = 'Delete';

    const actions = document.createElement('div');
    actions.className = 'actions';
    const cancelBtn = document.createElement('button');
    cancelBtn.className = 'btn';
    cancelBtn.type = 'button';
    cancelBtn.textContent = 'Cancel';
    const saveBtn = document.createElement('button');
    saveBtn.className = 'btn primary';
    saveBtn.type = 'button';
    saveBtn.textContent = 'Save';
    actions.append(cancelBtn, saveBtn);
    foot.append(deleteBtn, actions);
    card.append(head, area, foot);
    wrap.append(backdrop, card);
    shadow.append(wrap);
    editorWrap = wrap;
    editorCard = card;

    if (typeof card.showPopover === 'function') {
      try { card.showPopover(); } catch {}
    }

    const r = anchorEl.getBoundingClientRect();
    const cardW = Math.min(310, innerWidth - 16);
    const cardH = card.offsetHeight || 152;
    const top = innerHeight - r.bottom >= cardH + 12 ? r.bottom + 8 : Math.max(8, r.top - cardH - 8);
    const left = Math.max(8, Math.min(innerWidth - cardW - 8, r.left));
    card.style.top = Math.min(innerHeight - cardH - 8, Math.max(8, top)) + 'px';
    card.style.left = left + 'px';

    const save = () => {
      const comment = area.value.trim();
      if (!comment) return;
      closeEditor();
      window.ipc.postMessage('note:update:' + JSON.stringify({ id: item.id, comment }));
    };

    deleteBtn.addEventListener('click', () => {
      closeEditor();
      window.ipc.postMessage('note:delete:' + item.id);
    });
    closeBtn.addEventListener('click', closeEditor);
    cancelBtn.addEventListener('click', closeEditor);
    saveBtn.addEventListener('click', save);
    backdrop.addEventListener('mousedown', e => {
      e.preventDefault();
      e.stopPropagation();
      closeEditor();
    });
    area.addEventListener('keydown', e => {
      e.stopPropagation();
      if (e.key === 'Escape') {
        e.preventDefault();
        closeEditor();
      } else if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        save();
      }
    });
    requestAnimationFrame(() => area.focus());
  };

  const labels = pins.map(item => {
    const btn = document.createElement('button');
    btn.className = 'pin';
    btn.type = 'button';
    btn.title = item.comment || '';
    btn.textContent = item.number;
    btn.addEventListener('click', e => {
      e.preventDefault();
      e.stopPropagation();
      openEditor(item, btn);
    });
    shadow.append(btn);
    return { item, btn };
  });

  document.documentElement.append(layer);
  let frame;
  const paint = () => {
    frame = null;
    const offsets = new Map();
    for (const { item, btn } of labels) {
      let el = null;
      try { el = document.querySelector(item.css); } catch {}
      const r = el?.getBoundingClientRect();
      btn.hidden = !r || el === layer || !r.width || !r.height || r.bottom <= 0 || r.right <= 0;
      if (btn.hidden) continue;
      const offset = offsets.get(item.css) || 0;
      offsets.set(item.css, offset + 24);
      btn.style.left = Math.max(0, r.left + offset) + 'px';
      btn.style.top = Math.max(0, r.top) + 'px';
    }
  };
  const queue = () => { if (frame == null) frame = requestAnimationFrame(paint); };
  const observer = new MutationObserver(queue);
  observer.observe(document.body, { subtree: true, childList: true, attributes: true });
  const events = new AbortController();
  const options = { capture: true, signal: events.signal };
  for (const type of ['scroll', 'resize', 'load', 'transitionend']) addEventListener(type, queue, options);
  window.__loccleClearPins = () => {
    closeEditor();
    observer.disconnect();
    events.abort();
    cancelAnimationFrame(frame);
    layer.remove();
    delete window.__loccleClearPins;
  };
  addEventListener('pagehide', window.__loccleClearPins, options);
  paint();
}
