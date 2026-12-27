(() => {
  window.__loccleStopPick?.();
  const host = document.createElement('div');
  host.style.cssText = 'all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483647';
  const shadow = host.attachShadow({ mode: 'closed' });

  const style = document.createElement('style');
  style.textContent = `
    * { box-sizing: border-box; font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
    .box {
      position: fixed; pointer-events: none; display: none;
      outline: 2px solid #6155cc; background: rgba(97, 85, 204, 0.12);
      border-radius: 4px;
    }
    .tip {
      position: fixed; pointer-events: none; display: none;
      max-width: min(360px, calc(100vw - 16px));
      background: #242532; color: #fff; border-radius: 6px;
      padding: 5px 8px; font-size: 11px; line-height: 1.4;
      box-shadow: 0 4px 12px rgba(20, 22, 34, 0.24);
      white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    }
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
      width: 100%; min-height: 66px; max-height: 160px; resize: vertical;
      border: 1px solid #d5d4e3; border-radius: 7px; padding: 7px 9px;
      font-size: 12.5px; line-height: 1.45; color: #242532; background: #fafafd;
      outline: none;
    }
    textarea:focus { border-color: #6155cc; background: #ffffff; }
    .foot {
      display: flex; align-items: center; justify-content: space-between;
      gap: 6px; margin-top: 8px;
    }
    .hint { font-size: 10.5px; color: #6b7081; }
    .actions { display: flex; gap: 6px; }
    .btn {
      border: 1px solid #e5e6ec; background: #ffffff; color: #242532;
      border-radius: 6px; padding: 4px 10px; font-size: 12px; font-weight: 500;
      cursor: pointer;
    }
    .btn:hover { background: #f3f3f8; }
    .btn.primary {
      border-color: #6155cc; background: #6155cc; color: #ffffff;
    }
    .btn.primary:hover { background: #5146b8; }
    .btn:disabled { opacity: 0.45; cursor: default; }
  `;
  shadow.append(style);

  const box = document.createElement('div');
  box.className = 'box';
  const tip = document.createElement('div');
  tip.className = 'tip';
  shadow.append(box, tip);
  document.documentElement.append(host);

  const cleanText = (s, max) => (s || '').replace(/\s+/g, ' ').trim().slice(0, max);

  const pinPath = el => {
    const path = [];
    for (let cur = el; cur; cur = cur.parentElement) {
      let index = 1;
      for (let prev = cur.previousElementSibling; prev; prev = prev.previousElementSibling) index++;
      path.unshift(`:nth-child(${index})`);
    }
    return path.join(' > ');
  };

  const readableClasses = el => {
    if (!el.classList || !el.classList.length) return [];
    const list = [];
    for (const c of el.classList) {
      if (!c || c.length > 40 || /[:/\[\]]/.test(c)) continue;
      list.push(c);
      if (list.length >= 6) break;
    }
    return list;
  };

  const readableSelector = el => {
    if (el.id && document.querySelectorAll('#' + CSS.escape(el.id)).length === 1) {
      return '#' + CSS.escape(el.id);
    }
    const role = el.getAttribute?.('role');
    const aria = el.getAttribute?.('aria-label');
    if (role && aria) {
      return `${el.localName}[role="${role}"][aria-label="${cleanText(aria, 40)}"]`;
    }
    const parts = [];
    let cur = el;
    for (let depth = 0; cur && cur.nodeType === 1 && depth < 4; depth++) {
      let seg = cur.localName;
      if (cur.id) {
        parts.unshift('#' + CSS.escape(cur.id));
        break;
      }
      const cls = readableClasses(cur).slice(0, 2);
      if (cls.length) seg += '.' + cls.map(c => CSS.escape(c)).join('.');
      else if (cur.getAttribute?.('role')) seg += `[role="${cur.getAttribute('role')}"]`;
      if (cur.parentElement) {
        const same = Array.from(cur.parentElement.children).filter(c => c.localName === cur.localName);
        if (same.length > 1) seg += `:nth-of-type(${same.indexOf(cur) + 1})`;
      }
      parts.unshift(seg);
      cur = cur.parentElement;
    }
    return parts.join(' > ').slice(0, 240);
  };

  const elementText = el => cleanText(
    el.innerText || el.getAttribute?.('aria-label') || el.getAttribute?.('placeholder') || el.getAttribute?.('alt') || el.value || '',
    120
  );

  const nearbyText = (el, selfText) => {
    const pieces = [];
    const push = raw => {
      const t = cleanText(raw, 60);
      if (t && t !== selfText && !pieces.includes(t)) pieces.push(t);
    };
    const parent = el.parentElement;
    if (parent) {
      for (const sib of parent.children) {
        if (sib === el) continue;
        push(sib.innerText || sib.getAttribute?.('aria-label') || '');
        if (pieces.length >= 4) break;
      }
      if (pieces.length < 3 && parent.parentElement) {
        for (const el2 of parent.parentElement.children) {
          if (el2 === parent) continue;
          push(el2.innerText || '');
          if (pieces.length >= 4) break;
        }
      }
    }
    return pieces.join(' · ').slice(0, 180);
  };

  const labelFor = (tag, role, text) => {
    const kind = role || tag || 'element';
    return text ? `${kind} "${text.slice(0, 32)}${text.length > 32 ? '…' : ''}"` : `<${kind}>`;
  };

  const events = new AbortController();
  const listen = (type, handler) => window.addEventListener(type, handler, {
    capture: true, signal: events.signal
  });

  let popupOpen = false;
  let cardEl = null;

  const cleanup = () => {
    events.abort();
    if (cardEl && typeof cardEl.hidePopover === 'function') {
      try { cardEl.hidePopover(); } catch {}
    }
    host.remove();
    delete window.__loccleStopPick;
  };

  window.__loccleStopPick = cleanup;
  listen('pagehide', cleanup);

  listen('keydown', e => {
    if (e.key === 'Escape' && !popupOpen) {
      e.preventDefault();
      e.stopImmediatePropagation();
      cleanup();
      window.ipc.postMessage('pick:cancel');
    }
  });

  listen('pointermove', e => {
    if (popupOpen || !e.target || e.target === host) return;
    const r = e.target.getBoundingClientRect();
    if (!r.width && !r.height) return;
    const text = elementText(e.target);
    const role = e.target.getAttribute?.('role') || '';
    tip.textContent = `${labelFor(e.target.localName, role, text)} · ${Math.round(r.width)} × ${Math.round(r.height)}`;
    const top = r.top > 36 ? r.top - 30 : Math.min(innerHeight - 32, r.bottom + 8);
    const left = Math.max(8, Math.min(innerWidth - 260, r.left));
    Object.assign(tip.style, { display: 'block', top: top + 'px', left: left + 'px' });
    Object.assign(box.style, {
      display: 'block', left: r.left + 'px', top: r.top + 'px',
      width: r.width + 'px', height: r.height + 'px'
    });
  });

  const block = e => {
    if (popupOpen) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  };
  for (const type of ['pointerdown', 'pointerup', 'mousedown', 'mouseup']) listen(type, block);

  const openPopup = target => {
    popupOpen = true;
    tip.style.display = 'none';
    const r = target.getBoundingClientRect();
    Object.assign(box.style, {
      display: 'block', left: r.left + 'px', top: r.top + 'px',
      width: r.width + 'px', height: r.height + 'px'
    });

    const tag = target.localName || 'div';
    const role = cleanText(target.getAttribute?.('role') || '', 40);
    const text = elementText(target);
    const classes = readableClasses(target);
    const nearby = nearbyText(target, text);
    const pSelector = pinPath(target);
    const rSelector = readableSelector(target);

    const backdrop = document.createElement('div');
    backdrop.className = 'backdrop';

    const card = document.createElement('div');
    card.className = 'card';
    cardEl = card;
    if ('popover' in HTMLElement.prototype) {
      card.setAttribute('popover', 'manual');
    }

    const head = document.createElement('div');
    head.className = 'head';
    const badge = document.createElement('span');
    badge.className = 'badge';
    badge.textContent = labelFor(tag, role, text);
    const closeBtn = document.createElement('button');
    closeBtn.className = 'close';
    closeBtn.type = 'button';
    closeBtn.textContent = '×';
    head.append(badge, closeBtn);

    const area = document.createElement('textarea');
    area.placeholder = 'Add a note for this element…';

    const foot = document.createElement('div');
    foot.className = 'foot';
    const hint = document.createElement('span');
    hint.className = 'hint';
    hint.textContent = 'Enter to add · Esc to cancel';
    const actions = document.createElement('div');
    actions.className = 'actions';
    const cancelBtn = document.createElement('button');
    cancelBtn.className = 'btn';
    cancelBtn.type = 'button';
    cancelBtn.textContent = 'Cancel';
    const addBtn = document.createElement('button');
    addBtn.className = 'btn primary';
    addBtn.type = 'button';
    addBtn.textContent = 'Add';
    addBtn.disabled = true;
    actions.append(cancelBtn, addBtn);
    foot.append(hint, actions);
    card.append(head, area, foot);
    shadow.append(backdrop, card);

    if (typeof card.showPopover === 'function') {
      try { card.showPopover(); } catch {}
    }

    // Viewport-aware placement anchored next to the clicked element
    const cardW = Math.min(310, innerWidth - 16);
    const cardH = card.offsetHeight || 156;
    const spaceBelow = innerHeight - r.bottom;
    const top = spaceBelow >= cardH + 12
      ? r.bottom + 8
      : Math.max(8, r.top - cardH - 8);
    const left = Math.max(8, Math.min(innerWidth - cardW - 8, r.left));
    card.style.top = Math.min(innerHeight - cardH - 8, Math.max(8, top)) + 'px';
    card.style.left = left + 'px';

    const cancel = () => {
      cleanup();
      window.ipc.postMessage('pick:cancel');
    };

    const submit = () => {
      const comment = area.value.trim();
      if (!comment) return;
      const freshRect = target.getBoundingClientRect();
      const payload = {
        url: location.href,
        pin_selector: pSelector,
        selector: rSelector,
        tag,
        role: role || null,
        text: text || null,
        classes,
        nearby_text: nearby || null,
        rect: [
          Math.max(0, freshRect.left),
          Math.max(0, freshRect.top),
          Math.max(1, freshRect.width),
          Math.max(1, freshRect.height),
        ],
        comment,
      };
      // Hide highlight + popup cleanly before native snapshot captures the element
      cleanup();
      requestAnimationFrame(() => requestAnimationFrame(() => {
        window.ipc.postMessage('note:create:' + JSON.stringify(payload));
      }));
    };

    area.addEventListener('input', () => {
      addBtn.disabled = !area.value.trim();
    });
    area.addEventListener('keydown', e => {
      e.stopPropagation();
      if (e.key === 'Escape') {
        e.preventDefault();
        cancel();
      } else if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        submit();
      }
    });
    backdrop.addEventListener('mousedown', e => {
      e.preventDefault();
      e.stopPropagation();
      cancel();
    });
    closeBtn.addEventListener('click', cancel);
    cancelBtn.addEventListener('click', cancel);
    addBtn.addEventListener('click', submit);

    requestAnimationFrame(() => area.focus());
  };

  listen('click', e => {
    if (popupOpen) return;
    block(e);
    if (!e.isTrusted || !e.target || e.target === host) return;
    openPopup(e.target);
  });
})();
