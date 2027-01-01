const place = document.getElementById("start");
const reload = document.getElementById("reload");
const address = (id) => document.getElementById(id).href;
const say = (words) => (place.textContent = words);

// The theme that a person chose in the app. Without one, the page follows the system.
try {
  const theme = localStorage.getItem("labtether-appearance");
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
} catch {
  // This browser keeps nothing.
}

// Only a problem changes the words, here or in the app.
new MutationObserver(() => {
  place.parentElement.classList.add("stopped");
  reload.hidden = false;
}).observe(place, { childList: true });
reload.addEventListener("click", () => location.reload());

// GPUI adds a paragraph with its own error when the browser gives it nothing to draw with.
new MutationObserver(() => {
  const error = document.querySelector("body > p");
  if (error) {
    error.remove();
    say("LabTether draws with WebGL 2 or WebGPU. This browser has neither turned on.");
  }
}).observe(document.body, { childList: true });

// No `await` outside a function: a browser that does not know it would say "Loading" forever.
async function start() {
  // Start downloading the WASM binary concurrently with loading the JS glue module.
  const wasm = fetch(address("app-wasm"));
  const { default: init } = await import(address("app-js"));
  await init({ module_or_path: wasm });
}
start().catch((error) => {
  console.error(error);
  say("LabTether did not start in this browser. Reload the page, or open it in a current Chrome, Edge, Firefox or Safari.");
});
