({action, selector}) => {
    let matches;
    try { matches = document.querySelectorAll(selector); }
    catch { return 'invalid selector'; }
    if (matches.length !== 1) return 'missing or ambiguous selector';
    const el = matches[0];
    if (!el.checkVisibility({opacityProperty:true, visibilityProperty:true}) ||
        el.matches(':disabled') || el.closest('[inert],[aria-disabled="true"]')) return 'unavailable';
    el.scrollIntoView({block:'nearest', behavior:'instant'});
    const box = el.getBoundingClientRect();
    if (!el.contains(document.elementFromPoint(box.x + box.width/2, box.y + box.height/2))) return 'obscured';
    if (action === 'click') {
        const button = el instanceof HTMLButtonElement && !el.form && el.type !== 'reset';
        const fragment = el instanceof HTMLAnchorElement && !el.target && !el.download &&
            !el.hasAttribute('download') && !document.querySelector('base') &&
            el.getAttribute('href')?.startsWith('#');
        if (!button && !fragment && !el.matches('details > summary')) return 'unsupported click';
        el.click();
    } else {
        if (action === 'fill') {
            if (el.value || el.readOnly || !(el instanceof HTMLTextAreaElement ||
                (el instanceof HTMLInputElement && ['text','search','email'].includes(el.type)))) return 'unsupported input';
            const set = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value').set;
            set.call(el, el.type === 'email' ? 'demo@example.test' : 'Demo');
        } else {
            if (!(el instanceof HTMLSelectElement) || el.multiple) return 'unsupported dropdown';
            const next = [...el.options].find(o => !o.selected && o.value && !o.matches(':disabled'));
            if (!next) return 'no alternative';
            el.selectedIndex = next.index;
        }
        for (const type of ['input','change']) el.dispatchEvent(new Event(type, {bubbles:true}));
    }
    return 'dispatched';
}