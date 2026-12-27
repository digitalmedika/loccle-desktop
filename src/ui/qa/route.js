(() => {
  if (window.__loccleRouteHooked) return;
  window.__loccleRouteHooked = true;
  let last = location.href;
  const emit = () => {
    const next = location.href;
    if (next && next !== last) {
      last = next;
      try { window.ipc.postMessage('route:' + next); } catch {}
    }
  };
  for (const name of ['pushState', 'replaceState']) {
    const orig = history[name];
    if (typeof orig === 'function') {
      history[name] = function (...args) {
        const res = orig.apply(this, args);
        emit();
        return res;
      };
    }
  }
  window.addEventListener('popstate', emit);
  window.addEventListener('hashchange', emit);
})();
