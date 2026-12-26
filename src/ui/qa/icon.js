(() => {
  const link = document.querySelector('link[rel~="icon" i]');
  if (!link) return;
  const url = new URL(link.href, location.href);
  if (url.origin !== location.origin && url.protocol !== 'data:') return;
  const image = new Image(16, 16);
  image.onload = () => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 16;
    const ctx = canvas.getContext('2d');
    ctx.drawImage(image, 0, 0, 16, 16);
    const pixels = ctx.getImageData(0, 0, 16, 16).data;
    window.ipc.postMessage('icon:' + btoa(String.fromCharCode(...pixels)));
  };
  image.crossOrigin = 'anonymous';
  image.src = url.href;
})();