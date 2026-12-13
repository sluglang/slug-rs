(() => {
  "use strict";
  if (typeof navigator.clipboard?.writeText !== "function") return;

  function icon(copied = false) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    for (const [name, value] of Object.entries({viewBox: "0 0 24 24", fill: "none",
      stroke: "currentColor", "stroke-width": "1.7", "stroke-linecap": "round",
      "stroke-linejoin": "round", "aria-hidden": "true", focusable: "false"})) svg.setAttribute(name, value);
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", copied ? "m5 12 4 4L19 6" : "M7 15H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v2");
    svg.append(path);
    if (!copied) {
      const rect = document.createElementNS(ns, "rect");
      for (const [name, value] of Object.entries({x: "9", y: "9", width: "12", height: "12", rx: "2"})) rect.setAttribute(name, value);
      svg.append(rect);
    }
    return svg;
  }

  for (const code of document.querySelectorAll("pre > code")) {
    const pre = code.parentElement;
    if (pre.dataset.copyBound || !pre.parentNode || !code.textContent) continue;
    pre.dataset.copyBound = "true";
    const wrapper = document.createElement("div");
    wrapper.className = "code-snippet";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "code-copy-button";
    const status = document.createElement("span");
    status.className = "code-copy-status";
    status.setAttribute("role", "status");
    status.setAttribute("aria-live", "polite");
    let busy = false;
    let timer;
    function reset() {
      delete button.dataset.copyState;
      button.setAttribute("aria-label", "Copy code");
      button.title = "Copy code";
      button.replaceChildren(icon());
      status.textContent = "";
    }
    reset();
    pre.parentNode.insertBefore(wrapper, pre);
    wrapper.append(pre, button, status);
    button.addEventListener("click", async () => {
      if (busy) return;
      busy = true;
      clearTimeout(timer);
      reset();
      button.setAttribute("aria-busy", "true");
      try {
        // Start the clipboard write inside the user gesture, preserving exact text.
        await navigator.clipboard.writeText(code.textContent);
        button.dataset.copyState = "copied";
        button.setAttribute("aria-label", "Code copied");
        button.title = "Copied!";
        button.replaceChildren(icon(true));
        status.textContent = "Copied!";
      } catch (_) {
        button.dataset.copyState = "error";
        button.setAttribute("aria-label", "Copy failed. Try again");
        button.title = "Copy failed. Select the code and copy it";
        status.textContent = "Copy failed. Select and copy the code.";
      } finally {
        busy = false;
        button.removeAttribute("aria-busy");
        timer = setTimeout(reset, 2500);
      }
    });
  }
})();
