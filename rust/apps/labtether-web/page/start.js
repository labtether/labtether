const address = (id) => document.getElementById(id).href;
const say = (words) => (document.getElementById("start").textContent = words);
// GPUI adds a paragraph with its own error when the browser gives it nothing to draw with.
new MutationObserver(() => {
  const error = document.querySelector("body > p:not(#start)");
  if (error) {
    error.remove();
    say("LabTether draws with WebGL 2 or WebGPU. This browser has neither turned on.");
  }
}).observe(document.body, { childList: true });
try {
  // Start downloading the WASM binary concurrently with loading the JS glue module.
  const wasm = fetch(address("app-wasm"));
  const { default: init } = await import(address("app-js"));
  await init({ module_or_path: wasm });
} catch (error) {
  console.error(error);
  say("LabTether did not start in this browser. Reload the page, or open it in a current Chrome, Edge, Firefox or Safari.");
}
