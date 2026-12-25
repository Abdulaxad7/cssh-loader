// Runs next to every page, in a world of its own that the page cannot reach.
// Tells the desktop what a browser window would show by itself: the pointer's
// shape, drop-down lists, the right-click menu and what was copied.
(() => {
  const tell = (kind, value) => csshTell(JSON.stringify({ kind, value }));
  const of = (e) => { const t = e.composedPath()[0]; return t instanceof Element ? t : null; };
  let shape = "", list = null;

  addEventListener("mouseover", (e) => {
    const at = of(e);
    if (!at) return;
    let now = getComputedStyle(at).cursor.split(",").pop().trim();
    if (now === "auto") {
      const words = [...at.childNodes].some((n) => n.nodeType === 3 && n.data.trim());
      now = at.isContentEditable || (words && getComputedStyle(at).userSelect !== "none") ? "text" : "default";
    }
    if (now !== shape) tell("cursor", (shape = now));
  }, true);
  addEventListener("mouseout", (e) => { if (!e.relatedTarget) shape = ""; }, true);

  addEventListener("mousedown", (e) => {
    const at = of(e)?.closest("select");
    if (!at || e.button || at.multiple || at.size > 1 || at.disabled) return;
    e.preventDefault();
    at.focus();
    list = at;
    tell("choices", [...at.options].map((o) => [
      (o.selected ? "✓ " : "") + o.label,
      !o.disabled && !o.parentElement.disabled,
    ]));
  }, true);
  globalThis.csshChoose = (i) => {
    if (!list?.isConnected || !list.options[i] || list.selectedIndex === i) return;
    list.selectedIndex = i;
    for (const name of ["input", "change"]) list.dispatchEvent(new Event(name, { bubbles: true }));
  };

  const selected = () => {
    const at = document.activeElement;
    // Some fields, such as numbers, have no selection to ask for.
    if (at && typeof at.value === "string" && at.selectionStart != null) {
      return at.type === "password" ? "" : at.value.slice(at.selectionStart, at.selectionEnd);
    }
    return String(getSelection());
  };
  // After the page has had its say.
  addEventListener("contextmenu", (e) => {
    const link = of(e)?.closest("a[href]")?.href;
    setTimeout(() => {
      if (e.defaultPrevented) return;
      tell("menu", { link: /^https?:/.test(link ?? "") ? link : null, text: selected() !== "" });
    });
  });
  for (const name of ["copy", "cut"]) {
    addEventListener(name, (e) => {
      const text = e.defaultPrevented ? e.clipboardData.getData("text/plain") : selected();
      if (e.isTrusted && text) tell("copied", text);
    });
  }
  // From the script below. The same rule as in any browser: only right after
  // the user did something.
  addEventListener("cssh-copied", (e) => {
    if (navigator.userActivation.isActive && typeof e.detail === "string") tell("copied", e.detail);
  });
})();
