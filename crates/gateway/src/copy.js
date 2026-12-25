// Runs inside the page, for its own copy buttons.
(() => {
  const board = globalThis.Clipboard?.prototype;
  if (!board) return;
  const write = board.writeText;
  board.writeText = function writeText(text) {
    dispatchEvent(new CustomEvent("cssh-copied", { detail: String(text) }));
    return write.call(this, text);
  };
})();
