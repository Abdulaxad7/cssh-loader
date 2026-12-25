// Shows a virtual screen of the server, on top of noVNC. `ratio` is the
// number of the server's pixels per CSS pixel, for sharp pictures.
class CsshScreen extends noVNC.RFB {
  constructor(place, url, ratio, over, copied) {
    super(place, url, { shared: true });
    this.csshRatio = ratio;
    this.background = "transparent";
    this.scaleViewport = true;
    this.resizeSession = true;
    this.qualityLevel = 8;
    this.compressionLevel = 2;
    this.addEventListener("disconnect", () => {
      this.csshGone = true;
      this.csshEnded || over();
    });
    this.addEventListener("clipboard", (e) => this.csshEnded || copied(e.detail.text));

    // Takes the keyboard instead of the picture. Without a text field here,
    // browsers put pasted text, accents, emoji and dictation into the last
    // one used, which may be a terminal in another window.
    const field = (this.csshField = document.createElement("textarea"));
    field.setAttribute("aria-label", "Linux program");
    for (const name of ["autocapitalize", "autocomplete", "autocorrect"]) field.setAttribute(name, "off");
    field.spellcheck = false;
    place.append(field);
    this._canvas.removeAttribute("tabindex");
    place.addEventListener("mousedown", (e) => e.preventDefault(), true);
    for (const name of ["keydown", "keyup"]) field.addEventListener(name, (e) => this.csshKey(e));
    let composing = false;
    const typed = () => {
      const text = field.value;
      field.value = "";
      for (const c of text) this.csshType(c);
    };
    field.addEventListener("compositionstart", () => (composing = true));
    field.addEventListener("compositionend", () => { composing = false; typed(); });
    field.addEventListener("input", () => composing || typed());
    field.addEventListener("paste", (e) => {
      e.preventDefault();
      this.csshInsert(e.clipboardData.getData("text/plain"));
    });
    // A key held while leaving would otherwise repeat forever over there.
    field.addEventListener("blur", () => this._keyboard?._allKeysUp?.());
  }
  focus() {
    this.csshField.focus({ preventScroll: true });
  }
  // noVNC asks for this both to shrink the picture and to size the screen.
  // Only the second is in the server's pixels.
  _screenSize() {
    const s = super._screenSize();
    return this.csshAsking ? { w: Math.round(s.w * this.csshRatio), h: Math.round(s.h * this.csshRatio) } : s;
  }
  _requestRemoteResize() {
    const place = this._screen?.getBoundingClientRect();
    if (!place?.width || !place.height) return; // Hidden, not tiny.
    this.csshAsking = true;
    try { super._requestRemoteResize(); } finally { this.csshAsking = false; }
  }
  csshType(c) {
    const code = c.codePointAt(0);
    if (c === "\n") this.sendKey(0xff0d, "Enter");
    else if (code >= 32) this.sendKey(code < 256 ? code : 0x1000000 + code, null);
  }
  csshCtrl(key, code) {
    this.sendKey(0xffe3, "ControlLeft", true);
    this.sendKey(key, code);
    this.sendKey(0xffe3, "ControlLeft", false);
  }
  csshInsert(text) {
    if (!text) return;
    this.clipboardPasteFrom(text);
    // The program asks for the text when it sees the keys, so it goes first.
    setTimeout(() => this.csshCtrl(0x76, "KeyV"), 60);
  }
  csshKey(e) {
    const mac = navigator.platform.startsWith("Mac");
    const letter = e.code.startsWith("Key") ? e.code.slice(3).toLowerCase() : "";
    // Accents are put together in the field.
    if (e.isComposing || e.keyCode === 229 || e.key === "Dead") return;
    // Comes back as a paste.
    if (letter === "v" && !e.shiftKey && (mac ? e.metaKey : e.ctrlKey && !e.altKey)) return;
    if (mac && (e.metaKey || e.key === "Meta")) {
      // Linux programs use Ctrl where a Mac uses Cmd.
      e.preventDefault();
      if (e.type !== "keydown") return;
      if (letter) this.csshCtrl(letter.charCodeAt(0) - (e.shiftKey ? 32 : 0), e.code);
      else if (e.key === "ArrowLeft") this.sendKey(0xff50, "Home");
      else if (e.key === "ArrowRight") this.sendKey(0xff57, "End");
      return;
    }
    const copy = new KeyboardEvent(e.type, {
      key: e.key, code: e.code, location: e.location, repeat: e.repeat, cancelable: true,
      ctrlKey: e.ctrlKey, altKey: e.altKey, shiftKey: e.shiftKey,
      modifierAltGraph: e.getModifierState("AltGraph"), modifierCapsLock: e.getModifierState("CapsLock"),
      modifierNumLock: e.getModifierState("NumLock"),
    });
    this._canvas.dispatchEvent(copy);
    e.preventDefault();
  }
  csshEnd() {
    this.csshEnded = true;
    if (!this.csshGone) this.disconnect();
    this.csshField.remove();
  }
}
window.CsshScreen = CsshScreen;
