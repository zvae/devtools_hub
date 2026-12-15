// 使用原生模态框预览截图，保留页面位置、键盘操作与关闭后的焦点。
(() => {
  const dialog = document.querySelector('.image-lightbox');
  if (!dialog || typeof dialog.showModal !== 'function') return;

  const image = dialog.querySelector('img');
  const caption = dialog.querySelector('figcaption');
  let trigger;

  document.querySelectorAll('.hero-preview').forEach((link) => {
    link.addEventListener('click', (event) => {
      // 保留用户主动使用组合键或鼠标中键打开原图的浏览器习惯。
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      const thumbnail = link.querySelector('img');
      image.src = link.href;
      image.alt = thumbnail.alt;
      image.width = Number(thumbnail.getAttribute('width'));
      image.height = Number(thumbnail.getAttribute('height'));
      caption.textContent = thumbnail.alt;
      trigger = link;
      dialog.showModal();
      document.documentElement.classList.add('preview-open');
      event.preventDefault();
    });
  });

  dialog.addEventListener('click', (event) => {
    if (event.target === dialog) dialog.close();
  });

  dialog.addEventListener('close', () => {
    document.documentElement.classList.remove('preview-open');
    trigger?.focus({ preventScroll: true });
    image.removeAttribute('src');
  });
})();
