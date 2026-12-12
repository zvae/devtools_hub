// 同步执行，重试 / 超时由 Rust 管理；不向远程页面注册宿主 IPC 或异步脚本任务。
try {
  if (window.top !== window || location.origin !== config.origin ||
      /login|oauth|account|auth/i.test(location.pathname + location.hash)) return false;
  let field;
  for (const selector of config.selectors) {
    const candidates = Array.from(document.querySelectorAll(selector)).filter(el => {
      const style = getComputedStyle(el);
      return el.getClientRects().length && style.visibility !== 'hidden' && style.display !== 'none' &&
        !el.disabled && !el.readOnly && !el.closest('[role="dialog"], [aria-modal="true"]') &&
        (el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement || el.isContentEditable);
    });
    if (candidates.length === 1) { field = candidates[0]; break; }
    if (candidates.length > 1) return false;
  }
  if (!field) return false;
  const read = () => field.isContentEditable ? field.innerText.replace(/\r\n/g, '\n') : field.value;
  if (config.verify) return read() === config.text;
  // 不截断原文后谎报成功；由复制兜底让用户自行处理站点限制。
  if (field.maxLength > 0 && config.text.length > field.maxLength) return false;
  if (!window.__devtoolsTranslateComposition) {
    const state = { active: false };
    document.addEventListener('compositionstart', () => state.active = true, true);
    document.addEventListener('compositionend', () => state.active = false, true);
    window.__devtoolsTranslateComposition = state;
  }
  if (window.__devtoolsTranslateComposition.active) return false;
  if (field.isContentEditable) {
    field.textContent = config.text;
  } else {
    // 使用原生 setter 绕过 React 的 value tracker，同时兼容 Vue v-model。
    const prototype = field instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(field, config.text);
  }
  field.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: config.text }));
  field.dispatchEvent(new Event('change', { bubbles: true }));
  return read() === config.text;
} catch (_) { return false; }
