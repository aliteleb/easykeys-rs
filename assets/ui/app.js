"use strict";
// Show script errors instead of leaving a blank window.
window.addEventListener("error", (e) => {
  const m = document.getElementById("main");
  if (m && !m.firstChild) m.innerHTML = `<div style="padding:30px;color:#ff8a8a;font:13px Consolas,monospace;white-space:pre-wrap">${String(e.message)}
${e.filename || ""}:${e.lineno || ""}</div>`;
});
/* InputForge UI. Talks to Rust through window.ipc (requests with ids, answered
   via ek._reply) and gets pushed state through ek.update / ek.event. */

// ------------------------------------------------------------------ helpers
const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const fileName = (p) => String(p || "").split(/[\\/]/).pop();
const stem = (p) => fileName(p).replace(/\.[^.]+$/, "");

let seq = 0;
const waiting = new Map();
function post(msg) { window.ipc.postMessage(JSON.stringify(msg)); }
function call(cmd, args = {}) {
  return new Promise((resolve, reject) => {
    const id = ++seq;
    waiting.set(id, { resolve, reject });
    post({ id, cmd, ...args });
  });
}
/** call(), showing failures as a toast. Returns undefined on failure. */
async function act(cmd, args, okText) {
  try {
    const r = await call(cmd, args);
    if (okText) toast(okText, "ok");
    return r ?? true;
  } catch (e) {
    toast(String(e.message || e), "bad");
    return undefined;
  }
}

// ------------------------------------------------------------------ icons (Material Design paths)
const P = {
  home: "M10,20V14H14V20H19V12H22L12,3L2,12H5V20H10Z",
  profiles: "M12,16L19.36,10.27L21,9L12,2L3,9L4.63,10.27M12,18.54L4.62,12.81L3,14.07L12,21.07L21,14.07L19.37,12.8L12,18.54Z",
  macro: "M7,2V13H10V22L17,10H13L17,2H7Z",
  mouse: "M11,1.07C7.05,1.56 4,4.92 4,9H11M4,15A8,8 0 0,0 12,23A8,8 0 0,0 20,15V11H4M13,1.07V9H20C20,4.92 16.94,1.56 13,1.07Z",
  settings: "M12,15.5A3.5,3.5 0 0,1 8.5,12A3.5,3.5 0 0,1 12,8.5A3.5,3.5 0 0,1 15.5,12A3.5,3.5 0 0,1 12,15.5M19.43,12.97C19.47,12.65 19.5,12.33 19.5,12C19.5,11.67 19.47,11.34 19.43,11L21.54,9.37C21.73,9.22 21.78,8.95 21.66,8.73L19.66,5.27C19.54,5.05 19.27,4.96 19.05,5.05L16.56,6.05C16.04,5.66 15.5,5.32 14.87,5.07L14.5,2.42C14.46,2.18 14.25,2 14,2H10C9.75,2 9.54,2.18 9.5,2.42L9.13,5.07C8.5,5.32 7.96,5.66 7.44,6.05L4.95,5.05C4.73,4.96 4.46,5.05 4.34,5.27L2.34,8.73C2.21,8.95 2.27,9.22 2.46,9.37L4.57,11C4.53,11.34 4.5,11.67 4.5,12C4.5,12.33 4.53,12.65 4.57,12.97L2.46,14.63C2.27,14.78 2.21,15.05 2.34,15.27L4.34,18.73C4.46,18.95 4.73,19.03 4.95,18.95L7.44,17.94C7.96,18.34 8.5,18.68 9.13,18.93L9.5,21.58C9.54,21.82 9.75,22 10,22H14C14.25,22 14.46,21.82 14.5,21.58L14.87,18.93C15.5,18.67 16.04,18.34 16.56,17.94L19.05,18.95C19.27,19.03 19.54,18.95 19.66,18.73L21.66,15.27C21.78,15.05 21.73,14.78 21.54,14.63L19.43,12.97Z",
  info: "M13,9H11V7H13M13,17H11V11H13M12,2A10,10 0 0,0 2,12A10,10 0 0,0 12,22A10,10 0 0,0 22,12A10,10 0 0,0 12,2Z",
  plus: "M19,13H13V19H11V13H5V11H11V5H13V11H19V13Z",
  trash: "M19,4H15.5L14.5,3H9.5L8.5,4H5V6H19M6,19A2,2 0 0,0 8,21H16A2,2 0 0,0 18,19V7H6V19Z",
  edit: "M20.71,7.04C21.1,6.65 21.1,6 20.71,5.63L18.37,3.29C18,2.9 17.35,2.9 16.96,3.29L15.12,5.12L18.87,8.87M3,17.25V21H6.75L17.81,9.93L14.06,6.18L3,17.25Z",
  pin: "M16,12V4H17V2H7V4H8V12L6,14V16H11.2V22H12.8V16H18V14L16,12Z",
  lock: "M12,17A2,2 0 0,0 14,15C14,13.89 13.1,13 12,13A2,2 0 0,0 10,15A2,2 0 0,0 12,17M18,8A2,2 0 0,1 20,10V20A2,2 0 0,1 18,22H6A2,2 0 0,1 4,20V10C4,8.89 4.9,8 6,8H7V6A5,5 0 0,1 12,1A5,5 0 0,1 17,6V8H18M12,3A3,3 0 0,0 9,6V8H15V6A3,3 0 0,0 12,3Z",
  mic: "M12,2A3,3 0 0,1 15,5V11A3,3 0 0,1 12,14A3,3 0 0,1 9,11V5A3,3 0 0,1 12,2M19,11C19,14.53 16.39,17.44 13,17.93V21H11V17.93C7.61,17.44 5,14.53 5,11H7A5,5 0 0,0 12,16A5,5 0 0,0 17,11H19Z",
  micOff: "M19,11C19,12.19 18.66,13.3 18.1,14.28L16.87,13.05C17.14,12.43 17.3,11.74 17.3,11H19M15,11.16L9,5.18V5A3,3 0 0,1 12,2A3,3 0 0,1 15,5V11L15,11.16M4.27,3L21,19.73L19.73,21L15.54,16.81C14.77,17.27 13.91,17.58 13,17.72V21H11V17.72C7.72,17.23 5,14.41 5,11H6.7C6.7,14 9.24,16.1 12,16.1C12.81,16.1 13.6,15.91 14.31,15.58L12.65,13.92L12,14A3,3 0 0,1 9,11V10.28L3,4.27L4.27,3Z",
  play: "M8,5.14V19.14L19,12.14L8,5.14Z",
  pause: "M14,19H18V5H14M6,19H10V5H6V19Z",
  record: "M12,2A10,10 0 0,0 2,12A10,10 0 0,0 12,22A10,10 0 0,0 22,12A10,10 0 0,0 12,2M12,7A5,5 0 0,1 17,12A5,5 0 0,1 12,17A5,5 0 0,1 7,12A5,5 0 0,1 12,7Z",
  stop: "M18,18H6V6H18V18Z",
  timer: "M12,20A7,7 0 0,1 5,13A7,7 0 0,1 12,6A7,7 0 0,1 19,13A7,7 0 0,1 12,20M19.03,7.39L20.45,5.97C20,5.46 19.55,5 19.04,4.56L17.62,6C16.07,4.74 14.12,4 12,4A9,9 0 0,0 3,13A9,9 0 0,0 12,22C17,22 21,17.97 21,13C21,10.88 20.26,8.93 19.03,7.39M11,14H13V8H11M15,1H9V3H15V1Z",
  move: "M13,6V11H18V7.75L22.25,12L18,16.25V13H13V18H16.25L12,22.25L7.75,18H11V13H6V16.25L1.75,12L6,7.75V11H11V6H7.75L12,1.75L16.25,6H13Z",
  launch: "M14,3V5H17.59L7.76,14.83L9.17,16.24L19,6.41V10H21V3M19,19H5V5H12V3H5C3.89,3 3,3.9 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19V12H19V19Z",
  search: "M9.5,3A6.5,6.5 0 0,1 16,9.5C16,11.11 15.41,12.59 14.44,13.73L14.71,14H15.5L20.5,19L19,20.5L14,15.5V14.71L13.73,14.44C12.59,15.41 11.11,16 9.5,16A6.5,6.5 0 0,1 3,9.5A6.5,6.5 0 0,1 9.5,3M9.5,5C7,5 5,7 5,9.5C5,12 7,14 9.5,14C12,14 14,12 14,9.5C14,7 12,5 9.5,5Z",
  close: "M19,6.41L17.59,5L12,10.59L6.41,5L5,6.41L10.59,12L5,17.59L6.41,19L12,13.41L17.59,19L19,17.59L13.41,12L19,6.41Z",
  check: "M21,7L9,19L3.5,13.5L4.91,12.09L9,16.17L19.59,5.59L21,7Z",
  keyboard: "M19,10H17V8H19M19,13H17V11H19M16,10H14V8H16M16,13H14V11H16M16,17H8V15H16M7,10H5V8H7M7,13H5V11H7M8,11H10V13H8M8,8H10V10H8M11,11H13V13H11M11,8H13V10H11M20,5H4C2.89,5 2,5.89 2,7V17A2,2 0 0,0 4,19H20A2,2 0 0,0 22,17V7C22,5.89 21.1,5 20,5Z",
  back: "M20,11V13H8L13.5,18.5L12.08,19.92L4.16,12L12.08,4.08L13.5,5.5L8,11H20Z",
  arrowRight: "M4,15V9H12V4.16L19.84,12L12,19.84V15H4Z",
  copy: "M19,21H8V7H19M19,5H8A2,2 0 0,0 6,7V21A2,2 0 0,0 8,23H19A2,2 0 0,0 21,21V7A2,2 0 0,0 19,5M16,1H4A2,2 0 0,0 2,3V17H4V3H16V1Z",
  apps: "M16,20H20V16H16M16,14H20V10H16M10,8H14V4H10M16,8H20V4H16M10,14H14V10H10M4,14H8V10H4M4,20H8V16H4M10,20H14V16H10M4,8H8V4H4V8Z",
  command: "M6,2A4,4 0 0,1 10,6V8H14V6A4,4 0 0,1 18,2A4,4 0 0,1 22,6A4,4 0 0,1 18,10H16V14H18A4,4 0 0,1 22,18A4,4 0 0,1 18,22A4,4 0 0,1 14,18V16H10V18A4,4 0 0,1 6,22A4,4 0 0,1 2,18A4,4 0 0,1 6,14H8V10H6A4,4 0 0,1 2,6A4,4 0 0,1 6,2M16,18A2,2 0 0,0 18,20A2,2 0 0,0 20,18A2,2 0 0,0 18,16H16V18M14,10H10V14H14V10M6,16A2,2 0 0,0 4,18A2,2 0 0,0 6,20A2,2 0 0,0 8,18V16H6M8,6A2,2 0 0,0 6,4A2,2 0 0,0 4,6A2,2 0 0,0 6,8H8V6M18,8A2,2 0 0,0 20,6A2,2 0 0,0 18,4A2,2 0 0,0 16,6V8H18Z",
  monitor: "M21,16H3V4H21M21,2H3C1.89,2 1,2.89 1,4V16A2,2 0 0,0 3,18H10V20H8V22H16V20H14V18H21A2,2 0 0,0 23,16V4C23,2.89 22.1,2 21,2Z",
  shield: "M12,1L3,5V11C3,16.55 6.84,21.74 12,23C17.16,21.74 21,16.55 21,11V5L12,1Z",
  folder: "M10,4H4C2.89,4 2,4.89 2,6V18A2,2 0 0,0 4,20H20A2,2 0 0,0 22,18V8C22,6.89 21.1,6 20,6H12L10,4Z",
  repeat: "M17,17H7V14L3,18L7,22V19H19V13H17M7,7H17V10L21,6L17,2V5H5V11H7V7Z",
  once: "M12,2A10,10 0 0,1 22,12A10,10 0 0,1 12,22A10,10 0 0,1 2,12A10,10 0 0,1 12,2M10,7V9H12V17H14V7H10Z",
  toggle: "M17,7H7A5,5 0 0,0 2,12A5,5 0 0,0 7,17H17A5,5 0 0,0 22,12A5,5 0 0,0 17,7M17,15A3,3 0 0,1 14,12A3,3 0 0,1 17,9A3,3 0 0,1 20,12A3,3 0 0,1 17,15Z",
  advanced: "M3,17V19H9V17H3M3,5V7H13V5H3M13,21V19H21V17H13V15H11V21H13M7,9V11H3V13H7V15H9V9H7M21,13V11H11V13H21M15,9H17V7H21V5H17V3H15V9Z",
  times: "M13,4H11V9H6V11H11V16H13V11H18V9H13V4M20,18H4V20H20V18Z",
  chip: "M6,4H18V5H21V7H18V9H21V11H18V13H21V15H18V17H21V19H18V20H6V19H3V17H6V15H3V13H6V11H3V9H6V7H3V5H6V4M11,15V18H12V15H11M13,15V18H14V15H13M15,15V18H16V15H15Z",
  speed: "M12,16A3,3 0 0,1 9,13C9,11.88 9.61,10.9 10.5,10.39L20.21,4.77L14.68,14.35C14.18,15.33 13.17,16 12,16M12,3C13.81,3 15.5,3.5 16.97,4.32L14.87,5.53C14,5.19 13,5 12,5A8,8 0 0,0 4,13C4,15.21 4.89,17.21 6.34,18.65H6.35C6.74,19.04 6.74,19.67 6.35,20.06C5.96,20.45 5.32,20.45 4.93,20.07V20.07C3.12,18.26 2,15.76 2,13A10,10 0 0,1 12,3M22,13C22,15.76 20.88,18.26 19.07,20.07V20.07C18.68,20.45 18.05,20.45 17.66,20.06C17.27,19.67 17.27,19.04 17.66,18.65V18.65C19.11,17.2 20,15.21 20,13C20,12 19.81,11 19.46,10.1L20.67,8C21.5,9.5 22,11.18 22,13Z",
  light: "M12,6A6,6 0 0,1 18,12C18,14.22 16.79,16.16 15,17.2V19A1,1 0 0,1 14,20H10A1,1 0 0,1 9,19V17.2C7.21,16.16 6,14.22 6,12A6,6 0 0,1 12,6M14,21V22A1,1 0 0,1 13,23H11A1,1 0 0,1 10,22V21H14M20,11H23V13H20V11M1,11H4V13H1V11M13,1V4H11V1H13M4.92,3.5L7.05,5.64L5.63,7.05L3.5,4.93L4.92,3.5M16.95,5.63L19.07,3.5L20.5,4.93L18.37,7.05L16.95,5.63Z",
  startup: "M13,3H11V13H13V3M17.83,5.17L16.41,6.59C17.99,7.86 19,9.81 19,12A7,7 0 0,1 12,19A7,7 0 0,1 5,12C5,9.81 6.01,7.86 7.58,6.58L6.17,5.17C4.23,6.82 3,9.26 3,12A9,9 0 0,0 12,21A9,9 0 0,0 21,12C21,9.26 19.77,6.82 17.83,5.17Z",
  admin: "M12,1L3,5V11C3,16.55 6.84,21.74 12,23C17.16,21.74 21,16.55 21,11V5L12,1M12,5A3,3 0 0,1 15,8A3,3 0 0,1 12,11A3,3 0 0,1 9,8A3,3 0 0,1 12,5M17.13,17C15.92,18.85 14.11,20.24 12,20.92C9.89,20.24 8.08,18.85 6.87,17C6.53,16.5 6.24,16 6,15.47C6,13.82 8.71,12.47 12,12.47C15.29,12.47 18,13.79 18,15.47C17.76,16 17.47,16.5 17.13,17Z",
  border: "M3,3H21V21H3V3M5,5V19H19V5H5Z",
  bell: "M21,19V20H3V19L5,17V11C5,7.9 7.03,5.17 10,4.29C10,4.19 10,4.1 10,4A2,2 0 0,1 12,2A2,2 0 0,1 14,4C14,4.1 14,4.19 14,4.29C16.97,5.17 19,7.9 19,11V17L21,19M14,21A2,2 0 0,1 12,23A2,2 0 0,1 10,21",
  rgb: "M12,3A9,9 0 0,0 3,12A9,9 0 0,0 12,21A1.5,1.5 0 0,0 13.5,19.5C13.5,19.11 13.35,18.76 13.11,18.5C12.88,18.23 12.73,17.88 12.73,17.5A1.5,1.5 0 0,1 14.23,16H16A5,5 0 0,0 21,11C21,6.58 16.97,3 12,3M6.5,12A1.5,1.5 0 0,1 5,10.5A1.5,1.5 0 0,1 6.5,9A1.5,1.5 0 0,1 8,10.5A1.5,1.5 0 0,1 6.5,12M9.5,8A1.5,1.5 0 0,1 8,6.5A1.5,1.5 0 0,1 9.5,5A1.5,1.5 0 0,1 11,6.5A1.5,1.5 0 0,1 9.5,8M14.5,8A1.5,1.5 0 0,1 13,6.5A1.5,1.5 0 0,1 14.5,5A1.5,1.5 0 0,1 16,6.5A1.5,1.5 0 0,1 14.5,8M17.5,12A1.5,1.5 0 0,1 16,10.5A1.5,1.5 0 0,1 17.5,9A1.5,1.5 0 0,1 19,10.5A1.5,1.5 0 0,1 17.5,12Z",
  position: "M12,8A4,4 0 0,1 16,12A4,4 0 0,1 12,16A4,4 0 0,1 8,12A4,4 0 0,1 12,8M3.05,13H1V11H3.05C3.5,6.83 6.83,3.5 11,3.05V1H13V3.05C17.17,3.5 20.5,6.83 20.95,11H23V13H20.95C20.5,17.17 17.17,20.5 13,20.95V23H11V20.95C6.83,20.5 3.5,17.17 3.05,13M12,5A7,7 0 0,0 5,12A7,7 0 0,0 12,19A7,7 0 0,0 19,12A7,7 0 0,0 12,5Z",
  sidebar: "M3,3H21V21H3V3M9,5H5V19H9V5Z",
  wheel: "M12,5A1,1 0 0,1 13,6V9A1,1 0 0,1 12,10A1,1 0 0,1 11,9V6A1,1 0 0,1 12,5M12,1A7,7 0 0,1 19,8V16A7,7 0 0,1 12,23A7,7 0 0,1 5,16V8A7,7 0 0,1 12,1Z",
  duplicate: "M11,17H4A2,2 0 0,1 2,15V3A2,2 0 0,1 4,1H16V3H4V15H11V13L15,16L11,19V17M19,21V7H8V13H6V7A2,2 0 0,1 8,5H19A2,2 0 0,1 21,7V21A2,2 0 0,1 19,23H8A2,2 0 0,1 6,21V19H8V21H19Z",
  cursor: "M13.64,21.97C13.14,22.21 12.54,22 12.31,21.5L10.13,16.76L7.62,18.78C7.45,18.92 7.24,19 7,19A1,1 0 0,1 6,18V3A1,1 0 0,1 7,2C7.24,2 7.47,2.09 7.64,2.23L7.65,2.22L19.14,11.86C19.57,12.22 19.62,12.85 19.27,13.27C19.12,13.45 18.91,13.57 18.7,13.61L15.54,14.23L17.74,18.96C18,19.46 17.76,20.05 17.26,20.28L13.64,21.97Z",
};
const icon = (name, cls = "i") => `<svg class="${cls}" viewBox="0 0 24 24"><path d="${P[name] || P.info}"/></svg>`;

// ------------------------------------------------------------------ key names
const VK = {
  3: "Break", 8: "Backspace", 9: "Tab", 12: "Clear", 13: "Enter", 16: "Shift", 17: "Ctrl", 18: "Alt", 19: "Pause", 20: "Caps Lock",
  27: "Esc", 32: "Space", 33: "Page Up", 34: "Page Down", 35: "End", 36: "Home", 37: "Left", 38: "Up", 39: "Right", 40: "Down",
  41: "Select", 42: "Print", 43: "Execute", 44: "Print Screen", 45: "Insert", 46: "Delete", 47: "Help",
  91: "Win", 92: "Right Win", 93: "Menu", 95: "Sleep",
  106: "Num *", 107: "Num +", 108: "Num Sep", 109: "Num -", 110: "Num .", 111: "Num /",
  144: "Num Lock", 145: "Scroll Lock", 160: "Left Shift", 161: "Right Shift", 162: "Left Ctrl", 163: "Right Ctrl", 164: "Left Alt", 165: "Right Alt",
  166: "Browser Back", 167: "Browser Forward", 168: "Browser Refresh", 169: "Browser Stop", 170: "Browser Search", 171: "Browser Favorites", 172: "Browser Home",
  173: "Volume Mute", 174: "Volume Down", 175: "Volume Up", 176: "Next Track", 177: "Previous Track", 178: "Media Stop", 179: "Play / Pause",
  180: "Mail", 181: "Media Select", 182: "App 1", 183: "App 2",
  186: ";", 187: "=", 188: ",", 189: "-", 190: ".", 191: "/", 192: "`", 219: "[", 220: "\\", 221: "]", 222: "'", 226: "\\ (ISO)", 250: "Play", 251: "Zoom",
};
for (let i = 0; i <= 9; i++) { VK[48 + i] = String(i); VK[96 + i] = "Num " + i; }
for (let i = 0; i < 26; i++) VK[65 + i] = String.fromCharCode(65 + i);
for (let i = 1; i <= 24; i++) VK[111 + i] = "F" + i;
/** Short names for chips (modifiers without the side). */
const SHORT = { 160: "Shift", 161: "R Shift", 162: "Ctrl", 163: "R Ctrl", 164: "Alt", 165: "R Alt", 91: "Win", 92: "R Win" };
const MOUSE = {
  LButton: "Left Click", RButton: "Right Click", MButton: "Middle Click", XButton1: "Back (X1)", XButton2: "Forward (X2)",
  WheelUp: "Wheel Up", WheelDown: "Wheel Down", WheelLeft: "Wheel Left", WheelRight: "Wheel Right", Wheel: "Wheel",
};
const STD_MOUSE = new Set(Object.keys(MOUSE));
function keyLabel(device, key, short = true) {
  if (device === "Keyboard") {
    const vk = Number(key);
    return (short && SHORT[vk]) || VK[vk] || "Key " + vk;
  }
  return MOUSE[key] || key;
}
function keyChip(device, key) {
  const label = esc(keyLabel(device, key));
  if (device === "Keyboard") return `<span class="key">${label}</span>`;
  if (STD_MOUSE.has(key)) return `<span class="key mouse">${icon(key.startsWith("Wheel") ? "wheel" : "mouse")}${label}</span>`;
  return `<span class="key hw">${icon("chip")}${label}</span>`;
}
const keysHtml = (keys) => `<span class="keys">${keys.map((k) => keyChip(k.Device, String(k.Key))).join('<span class="plus">+</span>')}</span>`;

/** Key groups for the target picker. */
const KEY_GROUPS = [
  ["Mouse", ["LButton", "RButton", "MButton", "XButton1", "XButton2", "WheelUp", "WheelDown", "WheelLeft", "WheelRight"].map((k) => ({ Device: "Mouse", Key: k }))],
  ["Letters", range(65, 90)],
  ["Numbers", range(48, 57)],
  ["Function", range(112, 135)],
  ["Modifiers", [160, 161, 162, 163, 164, 165, 91, 92, 93, 20].map(kb)],
  ["Navigation & editing", [27, 9, 13, 32, 8, 45, 46, 36, 35, 33, 34, 37, 38, 39, 40, 44, 145, 19].map(kb)],
  ["Numpad", [...range(96, 105).map((k) => k.Key), 106, 107, 109, 110, 111, 144].map((v) => kb(Number(v)))],
  ["Media & browser", range(166, 183)],
  ["Symbols", [186, 187, 188, 189, 190, 191, 192, 219, 220, 221, 222, 226].map(kb)],
];
function kb(vk) { return { Device: "Keyboard", Key: String(vk) }; }
function range(a, b) { const r = []; for (let i = a; i <= b; i++) r.push(kb(i)); return r; }

// ------------------------------------------------------------------ app state
const S = {
  status: { active: "", paused: false, pinned: null, profiles: [], macros: 0, version: "" },
  doc: { settings: {}, profiles: [], macros: [], hardwareMaps: [] },
  route: { page: "home" },
  icons: {},
  mic: null,
};
const findProfile = (name) => S.doc.profiles.find((p) => p.Name === name);
const findMacro = (name) => S.doc.macros.find((m) => m.Name === name);
const isBuiltin = (x) => x && x.Group === "BuiltIn";
const isDefault = (p) => String(p.Default).toLowerCase() === "true";

async function loadDoc() {
  try { S.doc = await call("doc"); } catch (e) { toast(String(e.message || e), "bad"); }
}

// ------------------------------------------------------------------ toast / modal / confirm
function toast(text, kind = "") {
  const t = document.createElement("div");
  t.className = "toast " + kind;
  t.innerHTML = `<span class="dot"></span>${esc(text)}`;
  $("#toasts").append(t);
  setTimeout(() => { t.classList.add("out"); setTimeout(() => t.remove(), 220); }, kind === "bad" ? 3800 : 2200);
}

let modalClose = null;
function modal(html, { wide = false, onClose } = {}) {
  closeModal();
  const scrim = document.createElement("div");
  scrim.className = "scrim";
  scrim.innerHTML = `<div class="modal ${wide ? "wide" : ""}">${html}</div>`;
  scrim.addEventListener("mousedown", (e) => { if (e.target === scrim) closeModal(); });
  document.body.append(scrim);
  modalClose = () => { scrim.remove(); modalClose = null; onClose && onClose(); };
  return scrim.firstElementChild;
}
function closeModal() { if (modalClose) modalClose(); }

/** A delete button that needs a second click. */
function armDelete(btn, run) {
  btn.addEventListener("click", () => {
    if (btn.classList.contains("sure")) { run(); return; }
    btn.classList.add("sure");
    const old = btn.innerHTML;
    btn.innerHTML = `${icon("trash")}Click again to delete`;
    setTimeout(() => { btn.classList.remove("sure"); btn.innerHTML = old; }, 2600);
  });
}

// ------------------------------------------------------------------ app icons
function appIcon(path, fallback, color) {
  const letter = esc((fallback || "?").trim().charAt(0).toUpperCase());
  const bg = color ? `style="background:linear-gradient(135deg, ${esc(color)}66, ${esc(color)}22)"` : "";
  if (!path) return `<div class="app-icon" ${bg}><span class="letter">${letter}</span></div>`;
  const cached = S.icons[path];
  if (cached) return `<div class="app-icon" ${bg}><img src="${cached}"></div>`;
  return `<div class="app-icon" ${bg} data-icon="${esc(path)}"><span class="letter">${letter}</span></div>`;
}
function builtinIcon(p) {
  const color = p.Color || "#3d8bff";
  const name = p.Name === "System" ? "settings" : "monitor";
  return `<div class="app-icon" style="background:linear-gradient(135deg, ${esc(color)}, ${esc(color)}55)">${icon(name)}</div>`;
}
function profileIcon(p) { return isBuiltin(p) ? builtinIcon(p) : appIcon(p.AppLocation, p.Name, p.Color); }
const loadingIcons = new Set();
async function hydrateIcons(root = document) {
  for (const el of $$("[data-icon]", root)) {
    const path = el.dataset.icon;
    if (S.icons[path]) { el.innerHTML = `<img src="${S.icons[path]}">`; el.removeAttribute("data-icon"); continue; }
    if (loadingIcons.has(path)) continue;
    loadingIcons.add(path);
    call("appIcon", { path }).then((url) => {
      if (url) {
        S.icons[path] = url;
        for (const e of $$(`[data-icon="${CSS.escape(path)}"]`)) { e.innerHTML = `<img src="${url}">`; e.removeAttribute("data-icon"); }
      }
    }).catch(() => {});
  }
}

function profileSubtitle(p) {
  if (p.Name === "System") return "Always on, under every profile";
  if (isBuiltin(p)) return "When no app profile matches";
  if (p.DetectionMethod === "Title") return `Window title “${p.AppName}”`;
  return fileName(p.AppLocation) || "No app";
}

// ------------------------------------------------------------------ navigation
const NAV = [
  ["home", "Home", "home"],
  ["profiles", "Profiles", "profiles"],
  ["macros", "Macros", "macro"],
  ["hardware", "Mouse", "mouse"],
  ["settings", "Settings", "settings"],
  ["about", "About", "info"],
];
const ROOT_OF = { profile: "profiles", macro: "macros" };
let leaveGuard = null; // returns false to stay on the page

function go(route) {
  if (leaveGuard && leaveGuard() === false) return;
  leaveGuard = null;
  stopAllRecording();
  closeModal();
  S.route = route;
  render();
  $("#main").scrollTop = 0;
}

function renderNav() {
  const cur = ROOT_OF[S.route.page] || S.route.page;
  $("#navItems").innerHTML = NAV.map(([id, label, ic]) =>
    `<button class="nav-item ${cur === id ? "on" : ""}" data-go="${id}">${icon(ic)}${label}</button>`).join("");
}

function renderStatus() {
  const s = S.status;
  $("#navStatus").classList.toggle("paused", s.paused);
  $("#navState").textContent = s.paused ? "Paused" : s.pinned ? "Running · pinned" : "Running";
  $("#navProfile").textContent = s.active || "—";
  $("#ver").textContent = s.version ? "v" + s.version : "";
}

const PAGES = {};
let cleanups = [];
let lastRendered = "";
/** Runs `f` when the current page is re-rendered or left. */
function onCleanup(f) { cleanups.push(f); }
function render() {
  const old = cleanups; cleanups = [];
  old.forEach((f) => { try { f(); } catch {} });
  renderNav();
  renderStatus();
  const page = PAGES[S.route.page] || PAGES.home;
  const main = $("#main");
  // Animate only when arriving on a page, not when it redraws itself.
  const key = JSON.stringify(S.route);
  const still = key === lastRendered;
  lastRendered = key;
  main.innerHTML = `<div class="page ${still ? "still" : ""}">${page.html()}</div>`;
  page.mount && page.mount($(".page", main));
  hydrateIcons(main);
}
/** Re-render only pages that show live data (not editors with drafts). */
function refreshLive() {
  renderStatus();
  const page = PAGES[S.route.page];
  if (page && page.live) {
    const keepScroll = $("#main").scrollTop;
    render();
    $("#main").scrollTop = keepScroll;
  }
}

// ------------------------------------------------------------------ pushed state & events
const listeners = { captured: [], hardware: [], learn: [] };
window.ek = {
  _reply(id, v) {
    const w = waiting.get(id);
    if (!w) return;
    waiting.delete(id);
    if (v && "error" in v) w.reject(new Error(v.error)); else w.resolve(v ? v.ok : undefined);
  },
  update(status) {
    S.status = status;
    refreshLive();
  },
  async event(e) {
    switch (e.type) {
      case "captured": listeners.captured.forEach((f) => f(e)); break;
      case "hardware": listeners.hardware.forEach((f) => f(e)); break;
      case "learn": listeners.learn.forEach((f) => f(e.data)); break;
      case "mic": S.mic = e.muted; refreshLive(); break;
      case "data": await loadDoc(); refreshLive(); break;
    }
  },
  toast(text) { toast(text); },
};
function on(kind, f) { listeners[kind].push(f); return () => { listeners[kind] = listeners[kind].filter((x) => x !== f); }; }

// Recording (capture mode in Rust): one at a time, always stopped on leave/blur.
let recordingStop = null;
function startRecording(handler, onStop) {
  stopAllRecording();
  const off = on("captured", handler);
  call("record", { on: true }).catch(() => {});
  recordingStop = () => { off(); call("record", { on: false }).catch(() => {}); recordingStop = null; onStop && onStop(); };
}
function stopAllRecording() { if (recordingStop) recordingStop(); }
window.addEventListener("blur", stopAllRecording);
// Left clicks pass through while recording; ignore the ones made in this window.
let lastDomDown = 0;
window.addEventListener("pointerdown", () => { lastDomDown = performance.now(); }, true);
const clickedHere = () => performance.now() - lastDomDown < 120;

// ================================================================== HOME
PAGES.home = {
  live: true,
  html() {
    const s = S.status;
    const p = findProfile(s.active) || { Name: s.active || "—", Group: "BuiltIn" };
    const userProfiles = S.doc.profiles.filter((x) => x.Name !== "System");
    const micKnown = S.mic !== null;
    const bindings = S.doc.profiles.reduce((n, x) => n + (x.Configurations || []).length, 0);
    return `
      <div class="hero ${s.paused ? "paused" : ""}">
        <div>
          <div class="state"><span class="pulse"></span>${s.paused ? "Paused — press Insert to resume" : s.pinned ? "Running · profile pinned" : "Running · following the app in front"}</div>
          <div class="profile-big">
            ${profileIcon(p)}
            <div class="grow">
              <h2 class="ellipsis">${esc(p.Name)}</h2>
              <div class="meta">${esc(profileSubtitle(p))} · ${(p.Configurations || []).length} bindings</div>
            </div>
          </div>
        </div>
        <div class="hero-actions">
          <div class="toggle-row"><div class="grow"><div class="t">InputForge enabled</div><div class="d">Insert pauses anywhere</div></div><div class="switch ${s.paused ? "" : "on"}" id="hRun"></div></div>
          <div class="toggle-row"><div class="grow"><div class="t">Follow the app in front</div><div class="d">${s.pinned ? "Pinned to " + esc(s.pinned) : "Profiles switch on their own"}</div></div><div class="switch ${s.pinned ? "" : "on"}" id="hAuto"></div></div>
          <button class="btn" id="hEdit">${icon("edit")}Edit this profile</button>
        </div>
      </div>
      <div class="stats">
        <div class="card stat"><div class="ic" style="background:#3d8bff1f;color:#7fb0ff">${icon("profiles")}</div><div><b>${userProfiles.length}</b><span>Profiles</span></div></div>
        <div class="card stat"><div class="ic" style="background:#7a5cff22;color:#b8a6ff">${icon("macro")}</div><div><b>${S.doc.macros.length}</b><span>Macros</span></div></div>
        <div class="card stat"><div class="ic" style="background:#ff9a2e1f;color:#ffb766">${icon("keyboard")}</div><div><b>${bindings}</b><span>Bindings</span></div></div>
        <div class="card stat mic-card ${S.mic ? "muted" : ""}" id="hMic" title="Click to mute or unmute">
          <div class="mic-badge">${icon(S.mic ? "micOff" : "mic")}</div>
          <div><b style="font-size:16px">${!micKnown ? "Microphone" : S.mic ? "Muted" : "On"}</b><span>${micKnown ? "Click to " + (S.mic ? "unmute" : "mute") : "Checking…"}</span></div>
        </div>
      </div>
      <div class="section-title">Profiles <span class="grow"></span><button class="btn small ghost" data-go="profiles">Manage ${icon("arrowRight")}</button></div>
      <div class="plist">
        ${userProfiles.map((x) => `
          <div class="pitem ${x.Name === s.active ? "live" : ""}" data-pin="${esc(x.Name)}" title="${x.Name === s.pinned ? "Pinned — click to follow apps again" : "Click to pin this profile"}">
            ${profileIcon(x)}
            <div class="grow"><div class="name ellipsis">${esc(x.Name)}</div><div class="sub ellipsis">${esc(profileSubtitle(x))}</div></div>
            ${x.Name === s.pinned ? `<span class="tag blue">${icon("pin")}Pinned</span>` : x.Name === s.active ? '<span class="tag green">Active</span>' : ""}
          </div>`).join("")}
      </div>
      <p class="muted" style="margin-top:26px">Press <kbd>Insert</kbd> anywhere to pause or resume. Closing this window keeps InputForge running in the tray.</p>`;
  },
  mount(root) {
    $("#hRun", root).onclick = () => post({ cmd: "pause", value: !S.status.paused });
    $("#hAuto", root).onclick = () => post({ cmd: "pin", name: S.status.pinned ? null : S.status.active });
    $("#hEdit", root).onclick = () => go({ page: "profile", name: S.status.active });
    $("#hMic", root).onclick = async () => { const r = await act("toggleMic"); if (r) { S.mic = r.muted; refreshLive(); } };
    root.addEventListener("click", (e) => {
      const p = e.target.closest("[data-pin]");
      if (!p) return;
      const name = p.dataset.pin;
      post({ cmd: "pin", name: S.status.pinned === name ? null : name });
    });
    if (S.mic === null) call("micState").then((r) => { S.mic = r.muted; refreshLive(); }).catch(() => {});
  },
};

// ================================================================== PROFILES
let profileQuery = "";
function searchSort(items, q, key) {
  q = q.trim().toLowerCase();
  if (!q) return items;
  const starts = items.filter((x) => key(x).toLowerCase().startsWith(q));
  const contains = items.filter((x) => !key(x).toLowerCase().startsWith(q) && key(x).toLowerCase().includes(q));
  return [...starts, ...contains];
}
PAGES.profiles = {
  live: true,
  html() {
    const sys = S.doc.profiles.filter((p) => p.Name === "System");
    const desk = S.doc.profiles.filter((p) => isBuiltin(p) && p.Name !== "System");
    const users = S.doc.profiles.filter((p) => !isBuiltin(p));
    const list = searchSort([...sys, ...desk, ...users], profileQuery, (p) => p.Name);
    return `
      <div class="head">
        <div class="grow"><h1>Profiles</h1><div class="sub">Each app can have its own keys. The last matching profile wins.</div></div>
        <div class="search">${icon("search")}<input class="input" id="pq" placeholder="Search profiles" value="${esc(profileQuery)}"></div>
        <button class="btn primary" id="newProfile">${icon("plus")}New profile</button>
      </div>
      <div class="pgrid">
        ${list.map((p, i) => `
          <div class="pcard" style="--c:${esc(p.Color || "#3d8bff")};animation-delay:${Math.min(i, 14) * 25}ms" data-open="${esc(p.Name)}">
            <div class="tags">
              ${p.Name === S.status.active ? '<span class="tag green">Active</span>' : ""}
              ${p.Name === S.status.pinned ? `<span class="tag blue">${icon("pin")}Pinned</span>` : ""}
              ${isBuiltin(p) ? '<span class="tag">Built-in</span>' : ""}
            </div>
            ${profileIcon(p)}
            <div class="name ellipsis">${esc(p.Name)}</div>
            <div class="sub ellipsis">${esc(profileSubtitle(p))}</div>
            <div class="sub">${(p.Configurations || []).length} bindings</div>
          </div>`).join("")}
        ${profileQuery ? "" : `<div class="pcard add" id="addCard"><div class="plusicon">${icon("plus")}</div>New profile</div>`}
      </div>`;
  },
  mount(root) {
    const q = $("#pq", root);
    q.oninput = () => { profileQuery = q.value; render(); const n = $("#pq"); n.focus(); n.setSelectionRange(n.value.length, n.value.length); };
    $("#newProfile", root).onclick = newProfileModal;
    const add = $("#addCard", root);
    if (add) add.onclick = newProfileModal;
    root.addEventListener("click", (e) => {
      const c = e.target.closest("[data-open]");
      if (c) go({ page: "profile", name: c.dataset.open });
    });
  },
};

const COLORS = ["#FFCCCC", "#FFCCFF", "#CCFFCC", "#FFFFCC", "#CCCCFF", "#CCFFFF", "#FF9999", "#FF99FF", "#99FF99", "#FFFF99", "#9999FF", "#99FFFF",
  "#FF0000", "#FF00FF", "#00FF00", "#FFFF00", "#0000FF", "#00FFFF", "#CC0000", "#CC00CC", "#00CC00", "#CCCC00", "#0000CC", "#00CCCC",
  "#FF0077", "#FF7777", "#77FF00", "#77FF77", "#0077FF", "#77FFFF", "#FF7700", "#FF77FF", "#00FF77", "#FFFF77", "#7700FF", "#7777FF",
  "#990000", "#990099", "#009900", "#999900", "#000099", "#009999", "#770000", "#770077", "#007700", "#777700", "#000077", "#007777"];
const swatches = (current, attr = "data-color") => `<div style="display:grid;grid-template-columns:repeat(12,1fr);gap:6px">${COLORS.map((c) =>
  `<div ${attr}="${c}" title="${c}" style="aspect-ratio:1;border-radius:7px;background:${c};box-shadow:${c.toUpperCase() === String(current).toUpperCase() ? "0 0 0 2px #fff, 0 0 0 4px " + c : "inset 0 0 0 1px #0003"}"></div>`).join("")}</div>`;

async function newProfileModal() {
  const st = { source: "running", detect: "Location", windows: null, pick: null, color: "#00CC00", name: "" };
  const m = modal(`
    <div class="modal-head"><h2>New profile</h2><span class="grow"></span><button class="btn ghost icon" id="x">${icon("close")}</button></div>
    <div class="modal-body" id="body"></div>
    <div class="modal-foot"><span class="muted grow" id="err"></span><button class="btn" id="cancel">Cancel</button><button class="btn primary" id="create">${icon("check")}Create</button></div>`, { wide: true });
  const draw = () => {
    const list = st.windows === null ? `<div class="empty">Looking for open apps…</div>`
      : st.windows.length === 0 ? `<div class="empty">No open apps found</div>`
      : st.windows.map((w, i) => {
          const label = st.detect === "Title" ? w.title : w.name;
          const on = st.pick && st.pick.path === w.path && (st.detect === "Location" || st.pick.title === w.title);
          return `<div class="popt ${on ? "on" : ""}" data-w="${i}">${appIcon(w.path, w.name)}<div class="grow"><div class="ellipsis" style="font-weight:600;color:var(--text)">${esc(label)}</div><div class="ellipsis label">${esc(st.detect === "Title" ? w.name : w.title)}</div></div></div>`;
        }).join("");
    $("#body", m).innerHTML = `
      <div style="display:grid;grid-template-columns:1fr 300px;gap:22px">
        <div style="display:grid;gap:12px;align-content:start">
          <div class="row"><div class="seg" id="src"><button data-v="running" class="${st.source === "running" ? "on" : ""}">${icon("apps")}Open apps</button><button data-v="file" class="${st.source === "file" ? "on" : ""}">${icon("folder")}Choose a file</button></div>
          <span class="grow"></span>
          ${st.source === "running" ? `<div class="seg" id="det"><button data-v="Location" class="${st.detect === "Location" ? "on" : ""}" title="Good for apps whose title changes">By app</button><button data-v="Title" class="${st.detect === "Title" ? "on" : ""}" title="Good for apps with a fixed title">By window title</button></div>` : ""}</div>
          ${st.source === "running" ? `<div class="plistbox" style="max-height:330px">${list}</div>`
            : `<div class="recorder"><div>${st.pick ? appIcon(st.pick.path, st.pick.name) : icon("folder")}</div><div>${st.pick ? esc(st.pick.path) : "Pick the program (.exe) this profile is for"}</div><button class="btn" id="browse">${icon("folder")}Browse…</button></div>`}
        </div>
        <div style="display:grid;gap:14px;align-content:start">
          <div class="pcard" style="--c:${st.color};height:170px;animation:none">${st.pick ? appIcon(st.pick.path, st.name) : `<div class="app-icon">${icon("apps")}</div>`}<div class="name ellipsis">${esc(st.name || "Profile name")}</div><div class="sub ellipsis">${esc(st.pick ? (st.detect === "Title" ? "Window title" : fileName(st.pick.path)) : "Choose an app")}</div></div>
          <div><div class="label" style="margin-bottom:6px">Name</div><input class="input" id="pname" style="width:100%" value="${esc(st.name)}" placeholder="Profile name"></div>
          <div><div class="label" style="margin-bottom:6px">Color</div>${swatches(st.color)}</div>
        </div>
      </div>`;
    hydrateIcons(m);
    $$("#src button", m).forEach((b) => b.onclick = () => { st.source = b.dataset.v; st.pick = null; if (st.source === "file") st.detect = "Location"; draw(); });
    $$("#det button", m).forEach((b) => b.onclick = () => { st.detect = b.dataset.v; st.pick = null; draw(); });
    $$("[data-w]", m).forEach((el) => el.onclick = () => {
      const w = st.windows[Number(el.dataset.w)];
      st.pick = w;
      st.name = st.detect === "Title" ? w.title : w.name;
      draw();
    });
    $$("[data-color]", m).forEach((el) => el.onclick = () => { st.color = el.dataset.color; draw(); });
    const nameInput = $("#pname", m);
    nameInput.oninput = () => { st.name = nameInput.value; $(".pcard .name", m).textContent = st.name || "Profile name"; };
    const browse = $("#browse", m);
    if (browse) browse.onclick = async () => {
      const path = await act("browseExe");
      if (typeof path === "string") { st.pick = { path, name: stem(path), title: "" }; st.name = stem(path); draw(); }
    };
  };
  draw();
  $("#x", m).onclick = $("#cancel", m).onclick = closeModal;
  $("#create", m).onclick = async () => {
    if (!st.pick) { $("#err", m).textContent = "Choose an app first."; return; }
    const name = st.name.trim();
    if (!name) { $("#err", m).textContent = "The profile needs a name."; return; }
    const dup = S.doc.profiles.find((p) => p.Name.toLowerCase() === name.toLowerCase() && String(p.AppLocation).toLowerCase() === st.pick.path.toLowerCase());
    if (dup) { $("#err", m).textContent = "This profile already exists."; return; }
    const profile = {
      Name: name, Group: "", Default: "False", AppLocation: st.pick.path,
      AppName: st.detect === "Title" ? st.pick.title : name, DetectionMethod: st.detect, Color: st.color, Configurations: [],
    };
    const r = await act("saveProfile", { profile });
    if (r) { S.doc = r; closeModal(); toast("Profile created", "ok"); go({ page: "profile", name }); }
  };
  try {
    const all = await call("windows");
    st.windows = all.filter((w) => !/\\(SystemApps|SystemSettings)\\/i.test(w.path) && !/inputforge/i.test(w.path));
  } catch { st.windows = []; }
  if (m.isConnected) draw();
}

// ================================================================== PROFILE EDITOR
const sameSet = (a, b) => a.length === b.length && a.every((k) => b.some((x) => x.Device === k.Device && String(x.Key) === String(k.Key)));
function targetHtml(c) {
  if (c.Type === "KeysToKey") return keyChip(c.ToKey.Device, String(c.ToKey.Key));
  const m = findMacro(c.Macro);
  const command = m && (isBuiltin(m) || m.Profile);
  return `<span class="target ${command ? "command" : "macro"}">${icon(command ? "command" : "macro")}${esc(c.Macro)}${m ? "" : ' <span class="tag red">missing</span>'}</span>`;
}
/** Single-key binding of a mouse/hardware button in a profile, if any. */
const singleOf = (p, key) => (p.Configurations || []).find((c) => c.FromKeys.length === 1 && c.FromKeys[0].Device === "Mouse" && c.FromKeys[0].Key === key);

PAGES.profile = {
  live: true,
  html() {
    const p = findProfile(S.route.name);
    if (!p) return `<div class="empty">This profile no longer exists.</div>`;
    const confs = p.Configurations || [];
    const hw = S.doc.hardwareMaps || [];
    const where = p.Name === "System" ? "These bindings work everywhere, under every other profile."
      : isBuiltin(p) ? "Used whenever the app in front has no profile of its own."
      : p.DetectionMethod === "Title" ? `Used when a window titled <b>${esc(p.AppName)}</b> is in front.`
      : `Used when <b>${esc(fileName(p.AppLocation))}</b> is in front.`;
    const mb = (key, label) => {
      const c = singleOf(p, key);
      return { c, label: c ? (c.Type === "KeysToKey" ? keyLabel(c.ToKey.Device, String(c.ToKey.Key)) : c.Macro) : label };
    };
    const L = mb("LButton", "Left"), R = mb("RButton", "Right"), M = mb("MButton", "Middle"), X1 = mb("XButton1", "Back"), X2 = mb("XButton2", "Forward");
    return `
      <div class="head">
        <button class="back" data-go="profiles">${icon("back")}</button>
        ${profileIcon(p)}
        <div class="grow">
          <h1 class="ellipsis">${esc(p.Name)}</h1>
          <div class="sub ellipsis">${esc(isBuiltin(p) ? profileSubtitle(p) : p.AppLocation)}</div>
        </div>
        ${p.Name !== "System" ? `<button class="btn ${S.status.pinned === p.Name ? "primary" : ""}" id="pinBtn">${icon("pin")}${S.status.pinned === p.Name ? "Pinned" : "Pin"}</button>` : ""}
        ${isBuiltin(p) ? "" : `<button class="btn" id="propsBtn">${icon("edit")}Details</button><button class="btn danger" id="delProfile">${icon("trash")}Delete</button>`}
      </div>
      <div class="card tight row" style="margin-bottom:18px;background:linear-gradient(90deg, ${esc(p.Color || "#3d8bff")}18, transparent 60%), var(--panel)">
        <span style="color:${esc(p.Color || "#3d8bff")}">${icon("info")}</span><div class="grow">${where}</div>
      </div>
      <div class="editor">
        <div>
          <div class="section-title" style="margin-top:0">Bindings <span class="tag">${confs.length}</span><span class="grow"></span><button class="btn primary small" id="addBinding">${icon("plus")}Add binding</button></div>
          <div class="blist">
            ${confs.length === 0 ? `<div class="empty">${icon("keyboard")}<div>No bindings yet. Add one, or click a mouse button on the right.</div></div>` : ""}
            ${confs.map((c, i) => `
              <div class="binding" data-i="${i}" style="animation-delay:${Math.min(i, 12) * 20}ms">
                ${keysHtml(c.FromKeys)}
                <span class="arrow">${icon("arrowRight")}</span>
                <div class="grow">${targetHtml(c)}</div>
                <button class="btn small ghost icon" data-edit="${i}" title="Change target">${icon("edit")}</button>
                <button class="btn small danger icon del" data-del="${i}" title="Remove">${icon("trash")}</button>
              </div>`).join("")}
          </div>
        </div>
        <div style="display:grid;gap:14px;position:sticky;top:20px">
          <div class="card">
            <div class="row" style="margin-bottom:4px"><b class="grow">Mouse</b><span class="label">Click a button to bind it</span></div>
            <svg class="mouse-svg" viewBox="-50 10 420 275">
              <defs><linearGradient id="mbody" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#262734"/><stop offset="1" stop-color="#18191f"/></linearGradient></defs>
              <path d="M110,40 Q160,18 210,40 L218,150 Q222,255 160,268 Q98,255 102,150 Z" fill="url(#mbody)" stroke="#34353f" stroke-width="1.5"/>
              <g class="mbtn ${L.c ? "bound" : ""}" data-mb="LButton"><path class="shape" d="M110,42 Q132,31 157,28 L157,118 L104,118 Z"/></g>
              <g class="mbtn ${R.c ? "bound" : ""}" data-mb="RButton"><path class="shape" d="M163,28 Q188,31 210,42 L216,118 L163,118 Z"/></g>
              <g class="mbtn ${M.c ? "bound" : ""}" data-mb="MButton"><rect class="shape" x="152" y="50" width="16" height="44" rx="8"/></g>
              <g class="mbtn ${X2.c ? "bound" : ""}" data-mb="XButton2"><rect class="shape" x="94" y="132" width="13" height="32" rx="5"/></g>
              <g class="mbtn ${X1.c ? "bound" : ""}" data-mb="XButton1"><rect class="shape" x="94" y="170" width="13" height="32" rx="5"/></g>
              <line x1="104" y1="80" x2="40" y2="80" stroke="#3a3b48"/><text class="mlabel ${L.c ? "bound" : ""}" x="36" y="84" text-anchor="end">${esc(trim(L.label))}</text>
              <line x1="216" y1="80" x2="280" y2="80" stroke="#3a3b48"/><text class="mlabel ${R.c ? "bound" : ""}" x="284" y="84">${esc(trim(R.label))}</text>
              <line x1="168" y1="60" x2="280" y2="40" stroke="#3a3b48"/><text class="mlabel ${M.c ? "bound" : ""}" x="284" y="44">${esc(trim(M.label))}</text>
              <line x1="94" y1="148" x2="40" y2="140" stroke="#3a3b48"/><text class="mlabel ${X2.c ? "bound" : ""}" x="36" y="144" text-anchor="end">${esc(trim(X2.label))}</text>
              <line x1="94" y1="186" x2="40" y2="196" stroke="#3a3b48"/><text class="mlabel ${X1.c ? "bound" : ""}" x="36" y="200" text-anchor="end">${esc(trim(X1.label))}</text>
            </svg>
            ${hw.length ? `<div class="label" style="margin-top:6px">Extra buttons</div><div class="hw-row">${hw.map((m) => `<button class="hw-btn ${singleOf(p, m.KeyName) ? "bound" : ""}" data-mb="${esc(m.KeyName)}" title="${esc(singleOf(p, m.KeyName) ? "Bound — click to change" : "Click to bind")}">${icon("chip")}${esc(m.KeyName)}</button>`).join("")}</div>` : ""}
          </div>
        </div>
      </div>`;
  },
  mount(root) {
    const p = findProfile(S.route.name);
    if (!p) return;
    const pin = $("#pinBtn", root);
    if (pin) pin.onclick = () => post({ cmd: "pin", name: S.status.pinned === p.Name ? null : p.Name });
    const props = $("#propsBtn", root);
    if (props) props.onclick = () => profileDetailsModal(p);
    const del = $("#delProfile", root);
    if (del) armDelete(del, async () => {
      const r = await act("deleteProfile", { name: p.Name }, "Profile deleted");
      if (r) { S.doc = r; go({ page: "profiles" }); }
    });
    $("#addBinding", root).onclick = () => bindingModal(p, null);
    root.addEventListener("click", (e) => {
      const d = e.target.closest("[data-del]");
      if (d) { removeBinding(p, Number(d.dataset.del)); return; }
      const ed = e.target.closest("[data-edit]");
      if (ed) { const c = p.Configurations[Number(ed.dataset.edit)]; bindingModal(p, c.FromKeys, c); return; }
      const mb = e.target.closest("[data-mb]");
      if (mb) { const key = mb.dataset.mb; bindingModal(p, [{ Device: "Mouse", Key: key }], singleOf(p, key)); }
    });
    // Light up hardware buttons as they're pressed.
    onCleanup(on("hardware", (e) => {
      for (const b of $$(`.hw-btn[data-mb="${CSS.escape(e.name)}"]`, root)) b.classList.toggle("down", e.down);
    }));
  },
};
function trim(s) { s = String(s); return s.length > 18 ? s.slice(0, 17) + "…" : s; }

async function saveConfigs(p, confs, okText) {
  const r = await act("saveProfile", { original: p.Name, profile: { ...p, Configurations: confs } }, okText);
  if (r) { S.doc = r; render(); }
  return r;
}
function removeBinding(p, i) {
  const confs = [...p.Configurations];
  confs.splice(i, 1);
  saveConfigs(p, confs, "Binding removed");
}

function profileDetailsModal(p) {
  const st = { name: p.Name, color: p.Color || "#00CC00", detect: p.DetectionMethod || "Location", title: p.AppName, path: p.AppLocation };
  const m = modal(`
    <div class="modal-head"><h2>Profile details</h2><span class="grow"></span><button class="btn ghost icon" id="x">${icon("close")}</button></div>
    <div class="modal-body" id="body"></div>
    <div class="modal-foot"><button class="btn" id="cancel">Cancel</button><button class="btn primary" id="save">${icon("check")}Save</button></div>`);
  const draw = () => {
    $("#body", m).innerHTML = `
      <div style="display:grid;gap:16px">
        <div><div class="label" style="margin-bottom:6px">Name</div><input class="input" id="n" style="width:100%" value="${esc(st.name)}"></div>
        <div><div class="label" style="margin-bottom:6px">Program</div><div class="row"><input class="input grow" id="path" value="${esc(st.path)}"><button class="btn" id="browse">${icon("folder")}Browse</button></div></div>
        <div><div class="label" style="margin-bottom:6px">Detect by</div>
          <div class="seg" id="det"><button data-v="Location" class="${st.detect === "Location" ? "on" : ""}">Program path</button><button data-v="Title" class="${st.detect === "Title" ? "on" : ""}">Window title</button></div>
          ${st.detect === "Title" ? `<input class="input" id="title" style="width:100%;margin-top:8px" value="${esc(st.title)}" placeholder="Exact window title">` : ""}</div>
        <div><div class="label" style="margin-bottom:6px">Color</div>${swatches(st.color)}</div>
      </div>`;
    $("#n", m).oninput = (e) => st.name = e.target.value;
    $("#path", m).oninput = (e) => st.path = e.target.value;
    const t = $("#title", m);
    if (t) t.oninput = (e) => st.title = e.target.value;
    $$("#det button", m).forEach((b) => b.onclick = () => { st.detect = b.dataset.v; draw(); });
    $$("[data-color]", m).forEach((el) => el.onclick = () => { st.color = el.dataset.color; draw(); });
    $("#browse", m).onclick = async () => { const path = await act("browseExe"); if (typeof path === "string") { st.path = path; draw(); } };
  };
  draw();
  $("#x", m).onclick = $("#cancel", m).onclick = closeModal;
  $("#save", m).onclick = async () => {
    const profile = { ...p, Name: st.name.trim(), Color: st.color, DetectionMethod: st.detect, AppLocation: st.path, AppName: st.detect === "Title" ? st.title : st.name.trim() };
    const r = await act("saveProfile", { original: p.Name, profile }, "Profile saved");
    if (r) { S.doc = r; closeModal(); S.route = { page: "profile", name: profile.Name }; render(); }
  };
}

/** Add or change a binding: record the keys (unless given), then pick a target. */
function bindingModal(p, fixedFrom, existing) {
  const st = { from: fixedFrom ? [...fixedFrom] : [], recording: !fixedFrom, tab: "macros", q: "", target: null };
  if (existing) {
    st.target = existing.Type === "KeysToKey" ? { kind: "key", Device: existing.ToKey.Device, Key: String(existing.ToKey.Key) } : { kind: "macro", name: existing.Macro };
    if (existing.Type === "KeysToKey") st.tab = "keys";
    else { const mm = findMacro(existing.Macro); st.tab = mm && (isBuiltin(mm) || mm.Profile) ? "commands" : "macros"; }
  }
  const m = modal(`
    <div class="modal-head"><h2>${existing ? "Change binding" : "New binding"}</h2><span class="grow"></span><button class="btn ghost icon" id="x">${icon("close")}</button></div>
    <div class="modal-body" style="display:grid;gap:18px">
      <div id="rec"></div>
      <div id="pick"></div>
    </div>
    <div class="modal-foot"><span class="grow muted" id="sum"></span><button class="btn" id="cancel">Cancel</button><button class="btn primary" id="apply">${icon("check")}Apply</button></div>`,
    { wide: true, onClose: () => stopAllRecording() });

  const held = new Set();
  let lastX = 0, lastHw = 0;
  const finish = () => { stopAllRecording(); };
  const handler = (e) => {
    if (e.key === "LButton" && e.device === "Mouse") {
      // A click in this window (e.g. on a button) isn't part of the binding.
      setTimeout(() => { if (!clickedHere()) accept(e); }, 60);
      return;
    }
    accept(e);
  };
  const accept = (e) => {
    if (!st.recording) return;
    const id = e.device + ":" + e.key;
    const isX = e.device === "Mouse" && /^XButton[12]$/.test(e.key);
    const isHw = e.device === "Mouse" && !STD_MOUSE.has(e.key);
    const now = performance.now();
    if (e.down) {
      if (isX && now - lastHw < 200) return; // the side button already reported as an extra button
      if (isHw) { lastHw = now; if (now - lastX < 200) st.from = st.from.filter((k) => !/^XButton[12]$/.test(k.Key)); }
      if (isX) lastX = now;
      if (!st.from.some((k) => k.Device + ":" + k.Key === id) && st.from.length < 4) st.from.push({ Device: e.device, Key: e.key });
      held.add(id);
      if (e.key.startsWith("Wheel") || st.from.length >= 4) finish();
    } else {
      held.delete(id);
      if (held.size === 0 && st.from.length) finish();
    }
    drawRec();
  };
  const startRec = () => {
    st.from = []; held.clear(); st.recording = true;
    startRecording(handler, () => { st.recording = false; drawRec(); drawSum(); });
    drawRec();
  };
  const drawRec = () => {
    $("#rec", m).innerHTML = `
      <div class="recorder ${st.recording ? "live" : ""}">
        ${st.from.length ? keysHtml(st.from) : `<div style="font-size:15px;font-weight:600">${st.recording ? '<span class="rec-dot"></span>&nbsp; Press the key or keys to bind' : "Nothing recorded"}</div>`}
        <div class="muted" style="font-size:12px">${st.recording ? "Hold keys together for a combination (up to 4). Release to finish. Other apps don't see your keys while recording." : ""}</div>
        ${st.recording ? `<button class="btn small" id="stop">${icon("stop")}Stop</button>` : `<button class="btn small" id="again">${icon("record")}Record again</button>`}
      </div>`;
    const s = $("#stop", m); if (s) s.onclick = finish;
    const a = $("#again", m); if (a) a.onclick = startRec;
    drawSum();
  };
  const commandsFor = () => {
    const own = S.doc.macros.filter((x) => x.Profile && x.Profile === p.Name && !isBuiltin(x));
    const builtin = S.doc.macros.filter(isBuiltin);
    const group = (list) => {
      const by = {};
      for (const x of list) (by[x.Category || "General"] ||= []).push(x);
      return by;
    };
    return { own: group(own), builtin: group(builtin) };
  };
  const drawPick = () => {
    const q = st.q.trim().toLowerCase();
    const match = (s) => !q || String(s).toLowerCase().includes(q);
    let list = "";
    const mopt = (x, cls) => `<div class="popt ${st.target && st.target.kind === "macro" && st.target.name === x.Name ? "on" : ""}" data-macro="${esc(x.Name)}">${icon(cls === "command" ? "command" : "macro").replace('class="i"', `class="i ${cls}"`)}<span class="grow ellipsis">${esc(x.Name)}</span><span class="tag">${esc(typeName(x.Type))}</span></div>`;
    if (st.tab === "macros") {
      const ms = S.doc.macros.filter((x) => !isBuiltin(x) && !x.Profile && match(x.Name));
      list = ms.length ? ms.map((x) => mopt(x, "macro")).join("") : `<div class="empty" style="border:none">No macros${q ? " match" : " yet"}.</div>`;
      list += `<div class="popt" id="newMacro">${icon("plus")}<span>New macro…</span></div>`;
    } else if (st.tab === "keys") {
      for (const [g, keys] of KEY_GROUPS) {
        const ks = keys.filter((k) => match(keyLabel(k.Device, k.Key, false)));
        if (!ks.length) continue;
        list += `<div class="pgroup">${g}</div><div class="keygrid">${ks.map((k) => {
          const on = st.target && st.target.kind === "key" && st.target.Device === k.Device && String(st.target.Key) === String(k.Key);
          return `<div class="popt ${on ? "on" : ""}" data-key="${k.Device}:${k.Key}">${esc(keyLabel(k.Device, k.Key, false))}</div>`;
        }).join("")}</div>`;
      }
    } else {
      const c = commandsFor();
      for (const [title, groups] of [[`For ${p.Name}`, c.own], ["Built-in", c.builtin]]) {
        for (const [cat, xs] of Object.entries(groups)) {
          const ys = xs.filter((x) => match(x.Name));
          if (ys.length) list += `<div class="pgroup">${esc(title)} · ${esc(cat)}</div>` + ys.map((x) => mopt(x, "command")).join("");
        }
      }
      if (!isBuiltin(p)) list += `<div class="popt" id="newCommand">${icon("plus")}<span>New command for ${esc(p.Name)}…</span></div>`;
    }
    $("#pick", m).innerHTML = `
      <div class="picker">
        <div class="row"><b>Does</b><span class="grow"></span>
          <div class="seg" id="tabs">
            <button data-t="macros" class="${st.tab === "macros" ? "on" : ""}">${icon("macro")}Macros</button>
            <button data-t="keys" class="${st.tab === "keys" ? "on" : ""}">${icon("keyboard")}Key</button>
            <button data-t="commands" class="${st.tab === "commands" ? "on" : ""}">${icon("command")}Commands</button>
          </div>
          <div class="search">${icon("search")}<input class="input" id="q" placeholder="Search" value="${esc(st.q)}" style="width:190px"></div>
        </div>
        <div class="plistbox">${list}</div>
      </div>`;
    $$("#tabs button", m).forEach((b) => b.onclick = () => { st.tab = b.dataset.t; drawPick(); });
    const qi = $("#q", m);
    qi.oninput = () => { st.q = qi.value; drawPick(); const n = $("#q", m); n.focus(); n.setSelectionRange(n.value.length, n.value.length); };
    $$("[data-macro]", m).forEach((el) => el.onclick = () => { st.target = { kind: "macro", name: el.dataset.macro }; drawPick(); drawSum(); });
    $$("[data-key]", m).forEach((el) => el.onclick = () => {
      const [Device, ...rest] = el.dataset.key.split(":");
      st.target = { kind: "key", Device, Key: rest.join(":") };
      drawPick(); drawSum();
    });
    const nm = $("#newMacro", m); if (nm) nm.onclick = () => { closeModal(); newMacroModal(); };
    const nc = $("#newCommand", m); if (nc) nc.onclick = () => { closeModal(); newMacroModal(p.Name); };
  };
  const drawSum = () => {
    const t = st.target ? (st.target.kind === "key" ? keyChip(st.target.Device, st.target.Key) : `<span class="target macro">${icon("macro")}${esc(st.target.name)}</span>`) : '<span class="muted">choose what it does</span>';
    $("#sum", m).innerHTML = st.from.length ? `<span class="row" style="gap:10px">${keysHtml(st.from)}<span class="arrow">${icon("arrowRight")}</span>${t}</span>` : "";
    $("#apply", m).disabled = !(st.from.length && st.target) || st.recording;
  };
  $("#x", m).onclick = $("#cancel", m).onclick = closeModal;
  $("#apply", m).onclick = async () => {
    const from = st.from;
    const sys = findProfile("System");
    if (p.Name !== "System" && sys && sys.Configurations.some((c) => sameSet(c.FromKeys, from))) { toast("These keys are already bound in the System profile.", "bad"); return; }
    if (p.Name === "System") {
      const other = S.doc.profiles.find((x) => x.Name !== "System" && x.Configurations.some((c) => sameSet(c.FromKeys, from)));
      if (other) { toast(`These keys are already bound in ${other.Name}.`, "bad"); return; }
    }
    const t = st.target;
    if (t.kind === "key" && from.length === 1 && from[0].Device === t.Device && String(from[0].Key) === String(t.Key)) { toast("A key can't be bound to itself.", "bad"); return; }
    const conf = t.kind === "key"
      ? { Type: "KeysToKey", FromKeys: from.map((k) => ({ Device: k.Device, Key: String(k.Key) })), ToKey: { Device: t.Device, Key: String(t.Key) } }
      : { Type: "KeysToMacro", FromKeys: from.map((k) => ({ Device: k.Device, Key: String(k.Key) })), Macro: t.name };
    const confs = (p.Configurations || []).filter((c) => !sameSet(c.FromKeys, from));
    confs.push(conf);
    const r = await saveConfigs(p, confs, existing ? "Binding updated" : "Binding added");
    if (r) closeModal();
  };
  drawRec();
  drawPick();
  if (st.recording) startRec();
}

// ================================================================== MACROS
const TYPES = [
  ["NoRepeat", "Once", "once", "Runs the steps once every time you press the key."],
  ["RepeatTimes", "Times", "times", "Runs the steps a set number of times every time you press the key."],
  ["Repeat", "Repeat", "repeat", "Keeps repeating the steps for as long as you hold the key."],
  ["Toggle", "Toggle", "toggle", "One press starts repeating the steps, the next press stops them."],
  ["Advanced", "Advanced", "advanced", "Separate steps for when the key goes down, while it's held, and when it's released."],
];
const typeName = (t) => (TYPES.find((x) => x[0] === t) || [t, t])[1];
const typeIcon = (t) => (TYPES.find((x) => x[0] === t) || [0, 0, "macro"])[2];

/** One macro line as an object, mirroring Step::parse in Rust. */
function parseStep(line) {
  const parts = String(line).replace(/; /g, ";").replace(/, /g, ",").split(";").map((s) => s.trim());
  switch (parts[0]) {
    case "Keyboard": return { kind: "key", Device: "Keyboard", Key: parts[1], down: parts[2] === "Down" };
    case "Mouse":
      if (parts[1] === "Wheel") return { kind: "wheel", dir: parts[2] };
      return { kind: "key", Device: "Mouse", Key: parts[1], down: parts[2] === "Down" };
    case "MouseMovement": { const [x, y] = (parts[2] || "0,0").split(","); return { kind: "move", mode: parts[1] === "To" ? "To" : "By", x: +x || 0, y: +y || 0 }; }
    case "Sleep": return { kind: "sleep", ms: +parts[1] || 0 };
    case "LaunchApp": return { kind: "launch", path: (parts[1] || "").replace(/\*/g, ";"), args: parts[2] || "" };
    case "MuteMic": return { kind: "mute" };
  }
  return { kind: "bad", line };
}
function stepLine(s) {
  switch (s.kind) {
    case "key": return `${s.Device}; ${s.Key}; ${s.down ? "Down" : "Up"};`;
    case "wheel": return `Mouse; Wheel; ${s.dir};`;
    case "move": return `MouseMovement; ${s.mode}; ${s.x}, ${s.y};`;
    case "sleep": return `Sleep; ${Math.max(0, Math.round(s.ms))};`;
    case "launch": return `LaunchApp; ${s.path.replace(/;/g, "*")}; ${s.args};`;
    case "mute": return "MuteMic; ;";
  }
  return s.line;
}
function stepsPreview(m) {
  const lines = [...(m.OnPress || []), ...(m.WhileHolding || []), ...(m.OnRelease || [])];
  const out = [];
  for (const l of lines) {
    const s = parseStep(l);
    if (s.kind === "key" && s.down) out.push(keyLabel(s.Device, s.Key));
    else if (s.kind === "wheel") out.push("Wheel " + s.dir.toLowerCase());
    else if (s.kind === "move") out.push("Move mouse");
    else if (s.kind === "launch") out.push("Open " + (stem(s.path) || "app"));
    else if (s.kind === "mute") out.push("Mute mic");
    if (out.length > 7) { out.push("…"); break; }
  }
  return out.join("  ›  ") || "No steps";
}
const bindCount = (name) => S.doc.profiles.reduce((n, p) => n + (p.Configurations || []).filter((c) => c.Macro === name).length, 0);

let macroQuery = "";
let showCommands = false;
PAGES.macros = {
  live: true,
  html() {
    const all = S.doc.macros.filter((m) => showCommands || (!isBuiltin(m) && !m.Profile));
    const list = searchSort(all, macroQuery, (m) => m.Name);
    return `
      <div class="head">
        <div class="grow"><h1>Macros</h1><div class="sub">Sequences of keys, clicks, delays and actions you can bind to any key.</div></div>
        <div class="toggle-row" style="padding:7px 12px" id="showCmd"><span class="t">Show commands</span><div class="switch ${showCommands ? "on" : ""}"></div></div>
        <div class="search">${icon("search")}<input class="input" id="mq" placeholder="Search macros" value="${esc(macroQuery)}"></div>
        <button class="btn primary" id="newMacro">${icon("plus")}New macro</button>
      </div>
      <div style="display:grid;gap:8px">
        ${list.length === 0 ? `<div class="empty">${icon("macro")}<div>${macroQuery ? "No macros match." : "No macros yet. Create one to automate key sequences."}</div></div>` : ""}
        ${list.map((m, i) => {
          const n = bindCount(m.Name);
          const b = isBuiltin(m);
          return `
          <div class="mrow ${b ? "builtin" : ""}" data-open="${esc(m.Name)}" style="animation-delay:${Math.min(i, 14) * 18}ms">
            <div class="mico" ${b || m.Profile ? 'style="background:#ff58ff1a;color:#ff9cf0"' : ""}>${icon(b || m.Profile ? "command" : typeIcon(m.Type))}</div>
            <div class="grow" style="min-width:0">
              <div class="name ellipsis">${esc(m.Name)}</div>
              <div class="preview ellipsis">${esc(b ? (m.Desc || m.Category || "Built-in command") : stepsPreview(m))}</div>
            </div>
            ${m.Profile ? `<span class="tag">${esc(m.Profile)}</span>` : ""}
            ${b ? '<span class="tag">Built-in</span>' : `<span class="tag">${icon(typeIcon(m.Type))}${esc(typeName(m.Type))}${m.Type === "RepeatTimes" ? " ×" + esc(m.RepeatTimes || 1) : ""}</span>`}
            <span class="tag ${n ? "blue" : ""}" title="Bindings that use it">${n} ${n === 1 ? "binding" : "bindings"}</span>
            ${b ? "" : `<button class="btn small ghost icon" data-dup="${esc(m.Name)}" title="Duplicate">${icon("duplicate")}</button>
            <button class="btn small danger icon" data-del="${esc(m.Name)}" title="Delete">${icon("trash")}</button>`}
          </div>`;
        }).join("")}
      </div>`;
  },
  mount(root) {
    const q = $("#mq", root);
    q.oninput = () => { macroQuery = q.value; render(); const n = $("#mq"); n.focus(); n.setSelectionRange(n.value.length, n.value.length); };
    $("#showCmd", root).onclick = () => { showCommands = !showCommands; render(); };
    $("#newMacro", root).onclick = () => newMacroModal();
    for (const d of $$("[data-del]", root)) {
      armDelete(d, async () => {
        const r = await act("deleteMacro", { name: d.dataset.del }, "Macro deleted");
        if (r) { S.doc = r; render(); }
      });
    }
    root.addEventListener("click", async (e) => {
      if (e.target.closest("[data-del]")) return;
      const dup = e.target.closest("[data-dup]");
      if (dup) { const r = await act("duplicateMacro", { name: dup.dataset.dup }, "Macro duplicated"); if (r) { S.doc = r; render(); } return; }
      const o = e.target.closest("[data-open]");
      if (o) go({ page: "macro", name: o.dataset.open });
    });
  },
};

function newMacroModal(forProfile) {
  const st = { name: "", type: "Repeat", times: 2 };
  const m = modal(`
    <div class="modal-head"><h2>${forProfile ? "New command for " + esc(forProfile) : "New macro"}</h2><span class="grow"></span><button class="btn ghost icon" id="x">${icon("close")}</button></div>
    <div class="modal-body" id="body"></div>
    <div class="modal-foot"><button class="btn" id="cancel">Cancel</button><button class="btn primary" id="create">${icon("check")}Create</button></div>`, { wide: true });
  const draw = () => {
    const info = TYPES.find((t) => t[0] === st.type);
    $("#body", m).innerHTML = `
      <div style="display:grid;gap:18px">
        <div><div class="label" style="margin-bottom:6px">Name</div><input class="input" id="n" style="width:100%" placeholder="e.g. Copy and paste" value="${esc(st.name)}"></div>
        <div><div class="label" style="margin-bottom:8px">How it runs</div>
          <div class="types">${TYPES.map(([t, label, ic]) => `<button class="type-tile ${st.type === t ? "on" : ""}" data-t="${t}">${icon(ic)}${label}</button>`).join("")}</div>
          <div class="type-info">${esc(info[3])}</div>
          ${st.type === "RepeatTimes" ? `<div class="row" style="margin-top:12px"><span>Run</span><input class="input" type="number" min="1" max="1000" id="times" value="${st.times}" style="width:90px"><span>times per press</span></div>` : ""}
        </div>
      </div>`;
    const n = $("#n", m);
    n.oninput = () => st.name = n.value;
    n.onkeydown = (e) => { if (e.key === "Enter") create(); };
    $$("[data-t]", m).forEach((b) => b.onclick = () => { st.type = b.dataset.t; draw(); $("#n", m).focus(); });
    const t = $("#times", m);
    if (t) t.oninput = () => st.times = Math.max(1, parseInt(t.value) || 1);
  };
  const create = async () => {
    const macro = { Name: st.name.trim(), Type: st.type, Group: "", Category: forProfile ? "Commands" : "", Desc: "", Color: "", Profile: forProfile || "", OnPress: [], WhileHolding: [], OnRelease: [], RepeatTimes: st.type === "RepeatTimes" ? st.times : 1 };
    const r = await act("saveMacro", { macro }, "Macro created");
    if (r) { S.doc = r; closeModal(); go({ page: "macro", name: macro.Name }); }
  };
  draw();
  $("#n", m).focus();
  $("#x", m).onclick = $("#cancel", m).onclick = closeModal;
  $("#create", m).onclick = create;
}

// ------------------------------------------------------------------ macro editor
// The page is loaded from memory, where localStorage may be unavailable.
const store = {
  get(k) { try { return window.localStorage.getItem(k); } catch { return null; } },
  set(k, v) { try { window.localStorage.setItem(k, v); } catch {} },
};
const STD = { on: store.get("ek.std") !== "0", ms: +(store.get("ek.stdms") || 25) };
const saveStd = () => { store.set("ek.std", STD.on ? "1" : "0"); store.set("ek.stdms", String(STD.ms)); };
const SECTIONS = [["OnPress", "On press"], ["WhileHolding", "While holding"], ["OnRelease", "On release"]];

/** Display tokens for a section: with standard delays on, sleeps hide and Down/Up pairs merge. */
function tokens(lines, grouped) {
  const steps = lines.map(parseStep);
  const out = [];
  const used = new Set();
  for (let i = 0; i < steps.length; i++) {
    if (used.has(i)) continue;
    const s = steps[i];
    if (grouped && s.kind === "sleep") continue;
    if (grouped && s.kind === "key" && s.down) {
      let j = i + 1;
      while (j < steps.length && steps[j].kind === "sleep") j++;
      const t = steps[j];
      if (t && t.kind === "key" && !t.down && t.Device === s.Device && t.Key === s.Key) {
        used.add(j);
        out.push({ idx: [i, j], s, tap: true });
        continue;
      }
    }
    out.push({ idx: [i], s });
  }
  return out;
}

let medit = null; // { original, draft, dirty, sel:Set("sec:i"), active, recording }
PAGES.macro = {
  html() {
    const src = findMacro(S.route.name);
    if (!src) return `<div class="empty">This macro no longer exists.</div>`;
    if (!medit || medit.original !== src.Name) {
      medit = { original: src.Name, draft: JSON.parse(JSON.stringify(src)), dirty: false, sel: new Set(), active: "OnPress", recording: false };
      for (const [k] of SECTIONS) medit.draft[k] = medit.draft[k] || [];
    }
    const d = medit.draft;
    const ro = isBuiltin(src);
    const secs = d.Type === "Advanced" ? SECTIONS : [["OnPress", d.Type === "Repeat" || d.Type === "Toggle" ? "Steps (repeated)" : "Steps"]];
    if (!secs.some(([k]) => k === medit.active)) medit.active = "OnPress";
    const n = bindCount(src.Name);
    return `
      <div class="head">
        <button class="back" data-go="macros">${icon("back")}</button>
        <div class="mico" style="width:46px;height:46px">${icon(ro || d.Profile ? "command" : typeIcon(d.Type))}</div>
        <div class="grow" style="min-width:0">
          ${ro ? `<h1 class="ellipsis">${esc(d.Name)}</h1>` : `<input class="input name-input" id="mname" value="${esc(d.Name)}" spellcheck="false">`}
          <div class="sub">${ro ? "Built-in command · can't be edited" : d.Profile ? "Command for " + esc(d.Profile) : "Macro"} · used by ${n} ${n === 1 ? "binding" : "bindings"}</div>
        </div>
        <button class="btn" id="test" title="Runs it once after a short pause">${icon("play")}Test</button>
        ${ro ? "" : `<button class="btn primary" id="save" ${medit.dirty ? "" : "disabled"}>${icon("check")}Save</button>`}
      </div>
      ${ro ? "" : `
      <div class="card tight" style="padding:14px 16px">
        <div class="row wrap" style="gap:14px">
          <div class="seg" id="mtype">${TYPES.map(([t, label, ic]) => `<button data-t="${t}" class="${d.Type === t ? "on" : ""}" title="${esc(TYPES.find((x) => x[0] === t)[3])}">${icon(ic)}${label}</button>`).join("")}</div>
          ${d.Type === "RepeatTimes" ? `<div class="row"><input class="input" type="number" min="1" max="1000" id="rtimes" value="${esc(d.RepeatTimes || 1)}" style="width:80px"><span class="muted">times</span></div>` : ""}
          <span class="grow"></span>
          <div class="row" style="gap:10px"><div class="switch ${STD.on ? "on" : ""}" id="stdSw"></div><span>Standard delays</span>
            <input class="input" type="number" min="0" max="10000" id="stdMs" value="${STD.ms}" style="width:76px" ${STD.on ? "" : "disabled"}><span class="muted">ms</span></div>
        </div>
      </div>`}
      ${secs.map(([k, label]) => {
        const toks = tokens(d[k], STD.on);
        return `
        <div class="msection ${!ro && medit.active === k ? "active" : ""}" data-sec="${k}">
          <div class="msection-head">${label}<span class="tag">${d[k].length} lines</span><span class="grow"></span>${!ro && medit.active === k ? (medit.recording ? '<span class="rec-dot"></span> recording here' : "new steps go here") : ""}</div>
          <div class="msection-body">
            ${toks.length === 0 ? `<span class="hint">${ro ? "No steps." : "Empty. Record keys or add steps with the toolbar below."}</span>` : ""}
            ${toks.map((t) => stepHtml(k, t, ro)).join("")}
          </div>
        </div>`;
      }).join("")}
      ${ro ? "" : `
      <div class="toolbar">
        <button class="tool rec ${medit.recording ? "live" : ""}" id="tRec">${icon(medit.recording ? "stop" : "record")}${medit.recording ? "Stop recording" : "Record"}</button>
        <span class="vsep"></span>
        <button class="tool" id="tDelay" ${STD.on ? 'disabled style="opacity:.4" title="Turn off standard delays to add your own"' : ""}>${icon("timer")}Delay</button>
        <button class="tool" id="tKey">${icon("keyboard")}Key</button>
        <button class="tool" id="tMove">${icon("move")}Mouse move</button>
        <button class="tool" id="tWheel">${icon("wheel")}Wheel</button>
        <button class="tool" id="tLaunch">${icon("launch")}Open app</button>
        <button class="tool" id="tMute">${icon("micOff")}Mute mic</button>
        <span class="grow"></span>
        ${medit.sel.size ? `<span class="muted">${medit.sel.size} selected</span>
          <button class="tool" id="tLeft" title="Move left">◀</button><button class="tool" id="tRight" title="Move right">▶</button>
          <button class="tool" id="tDel" style="color:#ff7d89">${icon("trash")}Delete</button>` : `<button class="tool" id="tClear">${icon("trash")}Clear</button>`}
      </div>`}`;
  },
  mount(root) {
    const src = findMacro(S.route.name);
    if (!src) return;
    const d = medit.draft;
    const ro = isBuiltin(src);
    const changed = () => { medit.dirty = true; rerender(); };
    const rerender = () => {
      const y = $("#main").scrollTop;
      const focus = document.activeElement && document.activeElement.id;
      render();
      $("#main").scrollTop = y;
      if (focus === "mname") { const el = $("#mname"); el.focus(); el.setSelectionRange(el.value.length, el.value.length); }
    };
    leaveGuard = () => {
      if (medit && medit.dirty && !confirm("Leave without saving your changes?")) return false;
      medit = null;
      return true;
    };
    onCleanup(() => { if (medit && medit.recording) stopAllRecording(); });
    $("#test", root).onclick = async () => {
      if (await act("testMacro", { macro: finalMacro() })) toast("Running in a moment — switch to where it should type");
    };
    if (ro) return;
    const nameEl = $("#mname", root);
    nameEl.oninput = () => { d.Name = nameEl.value; if (!medit.dirty) { medit.dirty = true; $("#save").disabled = false; } };
    $$("#mtype button", root).forEach((b) => b.onclick = () => {
      const t = b.dataset.t;
      if (t !== "Advanced" && (d.WhileHolding.length || d.OnRelease.length)) {
        if (!confirm("Only the “On press” steps are kept for this type. Continue?")) return;
        d.WhileHolding = []; d.OnRelease = [];
      }
      d.Type = t;
      if (t === "RepeatTimes" && !(d.RepeatTimes > 1)) d.RepeatTimes = 2;
      changed();
    });
    const rt = $("#rtimes", root);
    if (rt) rt.onchange = () => { d.RepeatTimes = Math.max(1, parseInt(rt.value) || 1); changed(); };
    $("#stdSw", root).onclick = () => { STD.on = !STD.on; saveStd(); medit.sel.clear(); rerender(); };
    $("#stdMs", root).onchange = (e) => { STD.ms = Math.max(0, parseInt(e.target.value) || 0); saveStd(); changed(); };
    $("#save", root).onclick = save;

    // Section activation and step selection.
    root.addEventListener("click", (e) => {
      if (e.target.closest("input")) return;
      const st = e.target.closest("[data-step]");
      const sec = e.target.closest("[data-sec]");
      if (sec && medit.active !== sec.dataset.sec) { medit.active = sec.dataset.sec; medit.sel.clear(); if (!st) { rerender(); return; } }
      if (st) {
        const id = st.dataset.step;
        if (!(e.ctrlKey || e.shiftKey)) { const had = medit.sel.has(id) && medit.sel.size === 1; medit.sel.clear(); if (!had) medit.sel.add(id); }
        else if (medit.sel.has(id)) medit.sel.delete(id); else medit.sel.add(id);
        rerender();
      } else if (e.target.closest(".msection-body") && medit.sel.size) { medit.sel.clear(); rerender(); }
    });
    // Inline edits inside steps.
    root.addEventListener("change", (e) => {
      const el = e.target.closest("[data-field]");
      if (!el) return;
      const [k, i] = el.dataset.line.split(":");
      const s = parseStep(d[k][+i]);
      const f = el.dataset.field;
      if (f === "ms") s.ms = Math.max(0, parseInt(el.value) || 0);
      else if (f === "x" || f === "y") s[f] = parseInt(el.value) || 0;
      else if (f === "args") s.args = el.value;
      d[k][+i] = stepLine(s);
      changed();
    });
    root.addEventListener("click", (e) => {
      const m = e.target.closest("[data-movemode]");
      if (m) { const [k, i] = m.dataset.movemode.split(":"); const s = parseStep(d[k][+i]); s.mode = s.mode === "By" ? "To" : "By"; d[k][+i] = stepLine(s); changed(); }
    });

    const add = (...steps) => {
      const k = medit.active;
      const lines = steps.map(stepLine);
      // After the last selected step in this section, else at the end.
      const sel = [...medit.sel].filter((x) => x.startsWith(k + ":")).flatMap((x) => x.split(":")[1].split(",").map(Number));
      const at = sel.length ? Math.max(...sel) + 1 : d[k].length;
      if (d[k].length && STD.on && lines.length && !lines[0].startsWith("Sleep")) lines.unshift(stepLine({ kind: "sleep", ms: STD.ms }));
      d[k].splice(at, 0, ...lines);
      medit.sel.clear();
      changed();
    };
    $("#tDelay", root).onclick = () => add({ kind: "sleep", ms: STD.ms || 25 });
    $("#tMove", root).onclick = () => add({ kind: "move", mode: "By", x: 0, y: 0 });
    $("#tMute", root).onclick = () => add({ kind: "mute" });
    $("#tWheel", root).onclick = (e) => {
      menu(e.currentTarget, [["Wheel up", () => add({ kind: "wheel", dir: "Up" })], ["Wheel down", () => add({ kind: "wheel", dir: "Down" })]]);
    };
    $("#tLaunch", root).onclick = async () => {
      const path = await act("browseFile");
      if (typeof path === "string") add({ kind: "launch", path, args: "" });
    };
    $("#tKey", root).onclick = () => keyPickModal((k) => {
      add({ kind: "key", Device: k.Device, Key: k.Key, down: true }, ...(STD.on ? [] : [{ kind: "sleep", ms: 25 }]), { kind: "key", Device: k.Device, Key: k.Key, down: false });
    });
    $("#tRec", root).onclick = () => medit.recording ? stopAllRecording() : startMacroRecording(add, rerender);
    const del = $("#tDel", root);
    if (del) del.onclick = () => {
      const k = medit.active;
      const idx = new Set([...medit.sel].filter((x) => x.startsWith(k + ":")).flatMap((x) => x.split(":")[1].split(",").map(Number)));
      // With grouped view, take the hidden delay after each removed step along.
      if (STD.on) for (const i of [...idx]) { let j = i + 1; if (parseStep(d[k][j] || "").kind === "sleep" && !idx.has(j)) idx.add(j); }
      d[k] = d[k].filter((_, i) => !idx.has(i));
      medit.sel.clear();
      changed();
    };
    const mv = (dir) => {
      const k = medit.active;
      const toks = tokens(d[k], STD.on);
      const selTok = toks.map((t, i) => ({ t, i })).filter(({ t }) => medit.sel.has(k + ":" + t.idx.join(",")));
      if (selTok.length !== 1) { toast("Select one step to move it."); return; }
      const i = selTok[0].i, j = i + dir;
      if (j < 0 || j >= toks.length) return;
      // Rebuild the section from tokens, swapping the two (their hidden delays stay in place).
      const order = toks.map((t) => t.idx);
      [order[i], order[j]] = [order[j], order[i]];
      const usedIdx = new Set(order.flat());
      const rest = d[k].map((_, n) => n).filter((n) => !usedIdx.has(n));
      const lines = [];
      for (const g of order) { lines.push(...g.map((n) => d[k][n])); const z = rest.shift(); if (z !== undefined) lines.push(d[k][z]); }
      for (const z of rest) lines.push(d[k][z]);
      d[k] = lines;
      medit.sel.clear();
      // Keep the moved token selected.
      const nt = tokens(d[k], STD.on)[j];
      if (nt) medit.sel.add(k + ":" + nt.idx.join(","));
      changed();
    };
    const l = $("#tLeft", root), r = $("#tRight", root);
    if (l) l.onclick = () => mv(-1);
    if (r) r.onclick = () => mv(1);
    const clr = $("#tClear", root);
    if (clr) clr.onclick = () => { if (d[medit.active].length && confirm("Remove every step in this section?")) { d[medit.active] = []; changed(); } };
  },
};

function stepHtml(k, t, ro) {
  const s = t.s;
  const id = k + ":" + t.idx.join(",");
  const sel = medit.sel.has(id) ? "sel" : "";
  const line = k + ":" + t.idx[0];
  switch (s.kind) {
    case "key": {
      const dir = t.tap ? "" : `<span class="dir">${s.down ? "▼ down" : "▲ up"}</span>`;
      return `<span class="step ${sel}" data-step="${id}">${s.Device === "Mouse" ? icon("mouse") : ""}${esc(keyLabel(s.Device, s.Key, false))}${dir}</span>`;
    }
    case "wheel": return `<span class="step wheel ${sel}" data-step="${id}">${icon("wheel")}Wheel ${esc(s.dir.toLowerCase())}</span>`;
    case "sleep": return `<span class="step sleep ${sel}" data-step="${id}">${icon("timer")}<input type="number" min="0" data-field="ms" data-line="${line}" value="${s.ms}" ${ro ? "disabled" : ""}> ms</span>`;
    case "move": return `<span class="step move ${sel}" data-step="${id}">${icon("move")}<span class="dir" data-movemode="${line}" title="Click to switch between moving by an amount and moving to a screen point" style="cursor:pointer;text-decoration:underline dotted">${s.mode === "By" ? "by" : "to"}</span>
      <input type="number" data-field="x" data-line="${line}" value="${s.x}" ${ro ? "disabled" : ""}><input type="number" data-field="y" data-line="${line}" value="${s.y}" ${ro ? "disabled" : ""}></span>`;
    case "launch": return `<span class="step launch ${sel}" data-step="${id}" title="${esc(s.path)}">${appIconSmall(s.path)}<span class="ellipsis" style="max-width:160px">${esc(stem(s.path) || s.path)}</span><input data-field="args" data-line="${line}" placeholder="arguments" value="${esc(s.args)}" ${ro ? "disabled" : ""}></span>`;
    case "mute": return `<span class="step mute ${sel}" data-step="${id}">${icon("micOff")}Mute mic</span>`;
  }
  return `<span class="step ${sel}" data-step="${id}" style="background:#5a1e26">${esc(s.line)}</span>`;
}
function appIconSmall(path) {
  const url = S.icons[path];
  if (url) return `<img src="${url}">`;
  if (path && !loadingIcons.has(path)) {
    loadingIcons.add(path);
    call("appIcon", { path }).then((u) => { if (u) { S.icons[path] = u; if (S.route.page === "macro") { const y = $("#main").scrollTop; render(); $("#main").scrollTop = y; } } }).catch(() => {});
  }
  return icon("launch");
}

/** The draft as it will be saved: standard delays applied when on. */
function finalMacro() {
  const d = JSON.parse(JSON.stringify(medit.draft));
  d.Name = String(d.Name).trim();
  if (STD.on) for (const [k] of SECTIONS) d[k] = (d[k] || []).map((l) => { const s = parseStep(l); return s.kind === "sleep" ? stepLine({ kind: "sleep", ms: STD.ms }) : l; });
  if (d.Type !== "Advanced") { d.WhileHolding = []; d.OnRelease = []; }
  d.RepeatTimes = d.Type === "RepeatTimes" ? Math.max(1, parseInt(d.RepeatTimes) || 1) : (d.RepeatTimes || 1);
  return d;
}
async function save() {
  const m = finalMacro();
  const r = await act("saveMacro", { original: medit.original, macro: m }, "Macro saved");
  if (!r) return;
  S.doc = r;
  medit = null;
  S.route = { page: "macro", name: m.Name };
  render();
}

function startMacroRecording(add, rerender) {
  let last = 0;
  const pending = [];
  let flushT = 0;
  const flush = () => { clearTimeout(flushT); if (pending.length) add(...pending.splice(0)); };
  const push = (step) => {
    const now = performance.now();
    if (last && !STD.on) pending.push({ kind: "sleep", ms: Math.min(60000, Math.round(now - last)) });
    else if (last) pending.push({ kind: "sleep", ms: STD.ms });
    last = now;
    pending.push(step);
    clearTimeout(flushT);
    flushT = setTimeout(flush, 250);
  };
  const handler = (e) => {
    if (e.device === "Mouse" && /^XButton/.test(e.key)) return;
    if (e.device === "Mouse" && !STD_MOUSE.has(e.key)) return; // extra hardware buttons
    if (e.key === "LButton") { setTimeout(() => { if (!clickedHere()) take(e); }, 60); return; }
    take(e);
  };
  const take = (e) => {
    if (e.key.startsWith("Wheel")) { if (e.key === "WheelUp" || e.key === "WheelDown") push({ kind: "wheel", dir: e.key === "WheelUp" ? "Up" : "Down" }); return; }
    push({ kind: "key", Device: e.device, Key: e.key, down: e.down });
  };
  // `add` puts a standard delay before the batch when needed; the first event has none.
  medit.recording = true;
  medit.sel.clear();
  startRecording(handler, () => { flush(); if (medit) { medit.recording = false; rerender(); } });
  rerender();
}

/** Small popup menu under an element. */
function menu(anchor, items) {
  $$(".popmenu").forEach((x) => x.remove());
  const r = anchor.getBoundingClientRect();
  const el = document.createElement("div");
  el.className = "popmenu";
  el.style.cssText = `position:fixed;left:${r.left}px;bottom:${innerHeight - r.top + 6}px;z-index:50`;
  el.innerHTML = items.map(([t], i) => `<button data-i="${i}">${esc(t)}</button>`).join("");
  document.body.append(el);
  const close = () => { el.remove(); document.removeEventListener("mousedown", out, true); };
  const out = (e) => { if (!el.contains(e.target)) close(); };
  setTimeout(() => document.addEventListener("mousedown", out, true));
  el.onclick = (e) => { const b = e.target.closest("[data-i]"); if (b) { close(); items[+b.dataset.i][1](); } };
}

function keyPickModal(done) {
  let q = "";
  const m = modal(`
    <div class="modal-head"><h2>Add a key</h2><span class="grow"></span><div class="search">${icon("search")}<input class="input" id="q" placeholder="Search keys" style="width:200px"></div><button class="btn ghost icon" id="x">${icon("close")}</button></div>
    <div class="modal-body"><div class="plistbox" id="list" style="max-height:52vh"></div></div>`, { wide: true });
  const draw = () => {
    const ql = q.trim().toLowerCase();
    let html = "";
    for (const [g, keys] of KEY_GROUPS) {
      const ks = keys.filter((k) => !ql || keyLabel(k.Device, k.Key, false).toLowerCase().includes(ql));
      if (ks.length) html += `<div class="pgroup">${g}</div><div class="keygrid">${ks.map((k) => `<div class="popt" data-key="${k.Device}:${k.Key}">${esc(keyLabel(k.Device, k.Key, false))}</div>`).join("")}</div>`;
    }
    $("#list", m).innerHTML = html || '<div class="empty" style="border:none">No keys match.</div>';
  };
  draw();
  $("#q", m).focus();
  $("#q", m).oninput = (e) => { q = e.target.value; draw(); };
  $("#x", m).onclick = closeModal;
  $("#list", m).onclick = (e) => {
    const k = e.target.closest("[data-key]");
    if (!k) return;
    const [Device, ...rest] = k.dataset.key.split(":");
    closeModal();
    done({ Device, Key: rest.join(":") });
  };
}

// ================================================================== MOUSE / HARDWARE
const LIGHT_MODES = ["Breathing · slow", "Breathing", "Breathing · medium", "Cycle", "Cycle · fast", "Cycle · fastest", "Steady", "Off"];
const hw = { devices: null, learn: null, log: [], down: new Set(), name: "" };
const hex4 = (n) => Number(n || 0).toString(16).toUpperCase().padStart(4, "0");

PAGES.hardware = {
  html() {
    const maps = S.doc.hardwareMaps || [];
    const L = hw.learn;
    const devs = hw.devices;
    return `
      <div class="head">
        <div class="grow"><h1>Mouse</h1><div class="sub">DPI, lighting and extra buttons on supported mice. Learned buttons can be bound in any profile.</div></div>
        <button class="btn" id="hwRefresh">${icon("repeat")}Refresh</button>
      </div>
      <div class="section-title" style="margin-top:0">Devices</div>
      <div class="devices">
        ${devs === null ? `<div class="card muted">Looking for mice…</div>` : devs.length === 0 ? `<div class="empty">${icon("mouse")}<div>No mice found.</div></div>` : devs.map((d) => `
          <div class="card device">
            <div class="top">
              <div class="dico">${icon("mouse")}</div>
              <div class="grow" style="min-width:0"><b class="ellipsis" style="display:block">${esc(d.name)}</b><span class="muted" style="font-size:12px">${hex4(d.vid)}:${hex4(d.pid)} · ${d.channels} vendor channels</span></div>
              ${d.mapped ? `<span class="tag blue">${d.mapped} buttons</span>` : ""}
            </div>
            ${(d.dpi || []).map((x) => {
              const values = x.values || [];
              const cur = Math.max(0, values.indexOf(x.current));
              return `<div style="margin-top:16px">
                <div class="row"><span class="label grow">${icon("speed")} DPI${d.dpi.length > 1 ? " · device " + x.device : ""}</span><span class="dpi-val" data-dpival="${d.vid}:${d.pid}:${x.device}">${x.current || values[cur] || "—"}</span></div>
                <input type="range" class="slider" min="0" max="${Math.max(0, values.length - 1)}" step="1" value="${cur}" data-dpi="${d.vid}:${d.pid}:${x.device}" data-values="${values.join(",")}">
                <div class="row muted" style="font-size:11px;justify-content:space-between"><span>${values[0] || ""}</span><span>${values[values.length - 1] || ""}</span></div>
              </div>`;
            }).join("")}
            ${d.lighting ? `<div style="margin-top:14px"><div class="label" style="margin-bottom:6px">${icon("light")} Lighting</div>
              <select class="input" style="width:100%" data-light>${LIGHT_MODES.map((t, i) => `<option value="${i}" ${Number(d.lighting.mode) === i ? "selected" : ""}>${t}</option>`).join("")}</select></div>` : ""}
            ${!(d.dpi || []).length && !d.lighting ? `<div class="muted" style="margin-top:12px;font-size:12px">No DPI or lighting control for this mouse. Its extra buttons can still be learned below.</div>` : ""}
          </div>`).join("")}
      </div>

      <div class="section-title">Learn a button</div>
      <div class="card learn ${L ? L.state : ""}">
        <div class="learn-ico">${icon(L && L.state === "detected" ? "check" : "chip")}</div>
        <div>
          ${!L ? `<b>Teach InputForge an extra mouse button</b><div class="muted" style="font-size:13px;margin-top:3px">Start, then press the button once. InputForge pauses while it listens.</div>`
            : L.state === "detected" ? `<b>Button found</b><div class="row" style="margin-top:8px"><input class="input" id="mapName" placeholder="Name it, e.g. G7 or Sniper" value="${esc(hw.name)}" style="width:260px"><button class="btn primary" id="mapSave">${icon("check")}Save button</button></div>
                <div class="muted" style="font-size:12px;margin-top:6px">${esc(hex4(L.map.VID))}:${esc(hex4(L.map.PID))} · ${esc(L.map.RawButton !== undefined ? "side button " + L.map.RawButton : "report " + (L.map.UsagePage || ""))}</div>`
            : `<b><span class="rec-dot"></span>&nbsp; Listening… press the button now</b><div class="muted" style="font-size:13px;margin-top:3px">Press it once and let go. Buttons the mouse handles itself (like DPI) may not report anything.</div>`}
        </div>
        <div>${L ? `<button class="btn" id="learnStop">${icon("stop")}${L.state === "detected" ? "Cancel" : "Stop"}</button>` : `<button class="btn primary" id="learnStart">${icon("record")}Start</button>`}</div>
      </div>

      <div class="section-title">Learned buttons <span class="tag">${maps.length}</span></div>
      ${maps.length ? `<div class="maps">${maps.map((m) => `
        <div class="mapcard ${hw.down.has(m.KeyName) ? "down" : ""}" data-map="${esc(m.KeyName)}">
          <div class="bt">${esc(String(m.KeyName).slice(0, 4).toUpperCase())}</div>
          <div class="grow" style="min-width:0"><b class="ellipsis" style="display:block">${esc(m.KeyName)}</b><span class="muted" style="font-size:12px">${hex4(m.VID)}:${hex4(m.PID)}</span></div>
          <button class="btn small danger icon" data-rm="${esc(m.KeyName)}" title="Forget this button">${icon("trash")}</button>
        </div>`).join("")}</div>`
        : `<div class="empty">${icon("chip")}<div>No learned buttons yet.</div></div>`}
      ${hw.log.length ? `<div class="section-title">Reports <span class="grow"></span><button class="btn small ghost" id="logClear">Clear</button></div><div class="log" id="hwLog">${esc(hw.log.join("\n"))}</div>` : ""}`;
  },
  mount(root) {
    const reload = () => call("hwDevices").then((d) => { hw.devices = d; if (S.route.page === "hardware") render(); }).catch((e) => toast(String(e.message || e), "bad"));
    if (hw.devices === null) reload();
    $("#hwRefresh", root).onclick = () => { hw.devices = null; render(); reload(); };
    for (const r of $$("[data-dpi]", root)) {
      const values = r.dataset.values.split(",").map(Number);
      const [vid, pid, device] = r.dataset.dpi.split(":").map(Number);
      const label = $(`[data-dpival="${r.dataset.dpi}"]`, root);
      r.oninput = () => { label.textContent = values[+r.value]; };
      r.onchange = async () => {
        const res = await act("hwSetDpi", { vid, pid, device, dpi: values[+r.value] });
        if (res) { toast(`DPI set to ${res.dpi}`, "ok"); const d = hw.devices.find((x) => x.vid === vid && x.pid === pid); const e = d && d.dpi.find((x) => x.device === device); if (e) e.current = res.dpi; }
      };
    }
    const light = $("[data-light]", root);
    if (light) light.onchange = async () => { if (await act("hwSetLighting", { mode: +light.value }, "Lighting changed")) { const d = hw.devices.find((x) => x.lighting); if (d) d.lighting.mode = +light.value; } };
    const start = $("#learnStart", root);
    if (start) start.onclick = async () => { hw.log = []; hw.name = ""; if (await act("hwLearnStart")) { hw.learn = { state: "listening" }; render(); } };
    const stop = $("#learnStop", root);
    if (stop) stop.onclick = async () => { await act("hwLearnStop"); hw.learn = null; render(); };
    const name = $("#mapName", root);
    if (name) {
      name.focus();
      name.oninput = () => hw.name = name.value;
      const saveMap = async () => {
        const r = await act("hwSaveMap", { map: { ...hw.learn.map, KeyName: hw.name.trim() } }, "Button saved");
        if (r) { S.doc = r; hw.learn = null; hw.devices = null; render(); reload(); }
      };
      name.onkeydown = (e) => { if (e.key === "Enter") saveMap(); };
      $("#mapSave", root).onclick = saveMap;
    }
    for (const b of $$("[data-rm]", root)) armDelete(b, async () => {
      const r = await act("hwRemoveMap", { name: b.dataset.rm }, "Button removed");
      if (r) { S.doc = r; render(); }
    });
    const lc = $("#logClear", root);
    if (lc) lc.onclick = () => { hw.log = []; render(); };
    const log = $("#hwLog", root);
    if (log) log.scrollTop = log.scrollHeight;
    onCleanup(on("learn", (e) => {
      if (e.state === "raw") {
        hw.log.push(e.line);
        if (hw.log.length > 200) hw.log.shift();
        const l = $("#hwLog");
        if (l) { l.textContent = hw.log.join("\n"); l.scrollTop = l.scrollHeight; } else render();
        return;
      }
      hw.learn = e;
      render();
    }));
    onCleanup(on("hardware", (e) => {
      if (e.down) hw.down.add(e.name); else hw.down.delete(e.name);
      for (const c of $$(`.mapcard[data-map="${CSS.escape(e.name)}"]`)) c.classList.toggle("down", e.down);
    }));
    call("hwPressed").then((names) => { hw.down = new Set(names || []); for (const n of hw.down) for (const c of $$(`.mapcard[data-map="${CSS.escape(n)}"]`)) c.classList.add("down"); }).catch(() => {});
    leaveGuard = () => { if (hw.learn) { call("hwLearnStop").catch(() => {}); hw.learn = null; } return true; };
  },
};

// ================================================================== SETTINGS
const truthy = (v) => v === true || String(v).toLowerCase() === "true";
const POSITIONS = ["Top Left", "Top Center", "Top Right", "Middle Left", "Middle Right", "Bottom Left", "Bottom Center", "Bottom Right"];
const SETTING_GROUPS = [
  ["General", [
    ["StartEasyKeysOnSystemStartup", "startup", "Start with Windows", "Starts InputForge in the tray when you sign in."],
    ["RunAsadministrator", "admin", "Run as administrator", "Needed for keys to work while an app that runs as administrator is in front."],
    ["AutoHideSideMenu", "sidebar", "Compact side menu", "Shows only icons in the side menu."],
  ]],
  ["Microphone", [
    ["LockMicState", "lock", "Lock the microphone state", "Keeps the microphone muted or unmuted the way you set it, even if another app changes it."],
    ["MicRgbSync", "rgb", "Mic light on the motherboard", "Turns MSI Mystic Light red while muted and makes it pulse green with your voice."],
  ]],
  ["Indicators", [
    ["ShowMicOverlay", "mic", "Microphone indicator", "A small badge on screen that shows when the microphone is muted, with voice bars when it's on."],
    ["ShowMicScreenBorder", "border", "Screen border while talking", "A thin glow around the screen edges that follows your voice."],
    ["ShowMicToast", "bell", "Mute notification", "A short notice when the microphone is muted or unmuted."],
    ["ShowAppStatus", "shield", "Paused indicator", "A badge on screen while InputForge is paused."],
    ["ShowAppBorders", "monitor", "Window border for profiles", "Outlines the app in front when it has its own profile."],
  ]],
];
const SPOTS = {
  "Top Left": [8, 8], "Top Center": [67, 8], "Top Right": [126, 8],
  "Middle Left": [8, 34], "Middle Right": [126, 34],
  "Bottom Left": [8, 60], "Bottom Center": [67, 60], "Bottom Right": [126, 60],
};
PAGES.settings = {
  live: true,
  html() {
    const st = S.doc.settings || {};
    const pos = POSITIONS.includes(st.IndicatorPosition) ? st.IndicatorPosition : "Top Right";
    return `
      <div class="head"><div class="grow"><h1>Settings</h1><div class="sub">Changes apply right away.</div></div></div>
      ${SETTING_GROUPS.map(([g, rows]) => `
        <div class="section-title">${g}</div>
        <div class="card sgroup" style="padding:0">
          ${rows.map(([key, ic, t, d]) => `
            <div class="srow">
              <div class="ic">${icon(ic)}</div>
              <div class="grow"><div class="t">${t}</div><div class="d">${d}</div></div>
              <div class="switch ${truthy(st[key]) ? "on" : ""}" data-set="${key}"></div>
            </div>`).join("")}
          ${g === "Indicators" ? `
            <div class="srow">
              <div class="ic">${icon("position")}</div>
              <div class="grow"><div class="t">Indicator position</div><div class="d">Where the microphone and paused badges appear. Click a spot on the screen.</div>
                <select class="input" id="pos" style="margin-top:10px;width:200px">${POSITIONS.map((p) => `<option ${p === pos ? "selected" : ""}>${p}</option>`).join("")}</select></div>
              <div class="screen-preview">${POSITIONS.map((p) => `<div class="spot ${p === pos ? "on" : ""}" data-pos="${p}" title="${p}" style="left:${SPOTS[p][0]}px;top:${SPOTS[p][1]}px"></div>`).join("")}</div>
            </div>` : ""}
        </div>`).join("")}
      <div class="section-title">Data</div>
      <div class="card sgroup" style="padding:0">
        <div class="srow"><div class="ic">${icon("folder")}</div><div class="grow"><div class="t">Data folder</div><div class="d">Profiles, macros and settings live in data.db, in the same format as before.</div></div><button class="btn" id="openData">${icon("launch")}Open</button></div>
      </div>`;
  },
  mount(root) {
    const set = async (key, value) => {
      const st = S.doc.settings || {};
      const old = st[key];
      if (typeof value === "boolean" && typeof old === "string") value = value ? "True" : "False";
      st[key] = value; // show it right away
      render();
      try { S.doc = await call("setSetting", { key, value }); }
      catch (e) { toast(String(e.message || e), "bad"); await loadDoc(); }
      if (key === "AutoHideSideMenu") applyCompact();
      render();
    };
    for (const sw of $$("[data-set]", root)) sw.onclick = () => set(sw.dataset.set, !truthy((S.doc.settings || {})[sw.dataset.set]));
    $("#pos", root).onchange = (e) => set("IndicatorPosition", e.target.value);
    for (const s of $$("[data-pos]", root)) s.onclick = () => set("IndicatorPosition", s.dataset.pos);
    $("#openData", root).onclick = () => act("openDataFolder");
  },
};
function applyCompact() { document.body.classList.toggle("compact", truthy((S.doc.settings || {}).AutoHideSideMenu)); }

// ================================================================== ABOUT
PAGES.about = {
  html() {
    const users = S.doc.profiles.filter((p) => !isBuiltin(p)).length;
    return `
      <div class="about-hero">
        <div class="logo">${icon("keyboard")}</div>
        <h1>InputForge</h1>
        <div class="muted" style="margin-top:6px">Version ${esc(S.status.version || "")} · rebuilt in Rust</div>
        <p style="max-width:520px;margin:18px auto 0;color:var(--text-2)">Remap keys and mouse buttons per app, run macros, and keep your microphone under control — quietly, from the tray.</p>
      </div>
      <div class="stats" style="max-width:720px;margin:0 auto">
        <div class="card stat"><div class="ic" style="background:#3d8bff1f;color:#7fb0ff">${icon("profiles")}</div><div><b>${users}</b><span>App profiles</span></div></div>
        <div class="card stat"><div class="ic" style="background:#7a5cff22;color:#b8a6ff">${icon("macro")}</div><div><b>${S.doc.macros.length}</b><span>Macros</span></div></div>
        <div class="card stat"><div class="ic" style="background:#5ff0e01a;color:#5ff0e0">${icon("chip")}</div><div><b>${(S.doc.hardwareMaps || []).length}</b><span>Mouse buttons</span></div></div>
      </div>
      <div class="card" style="max-width:720px;margin:18px auto 0">
        <div class="row" style="margin-bottom:10px"><b class="grow">Shortcuts</b></div>
        <div class="row" style="padding:6px 0"><span class="grow">Pause or resume everywhere</span>${keyChip("Keyboard", "45")}</div>
        <div class="row" style="padding:6px 0"><span class="grow">Show this window</span><span class="muted">Click the tray icon</span></div>
      </div>
      <p class="muted" style="text-align:center;margin-top:28px">Copyright © 2022–${new Date().getFullYear()} Ali Teleb</p>`;
  },
};

// ================================================================== startup
document.addEventListener("click", (e) => {
  const g = e.target.closest("[data-go]");
  if (g) go({ page: g.dataset.go });
});
$("#navStatus").onclick = () => post({ cmd: "pause", value: !S.status.paused });
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && modalClose) closeModal();
  if (e.key === "s" && e.ctrlKey && S.route.page === "macro" && medit && medit.dirty) { e.preventDefault(); save(); }
});
document.addEventListener("contextmenu", (e) => { if (!e.target.closest("input, textarea")) e.preventDefault(); });
(async () => {
  await loadDoc();
  applyCompact();
  render();
  post({ cmd: "ready" });
})();
