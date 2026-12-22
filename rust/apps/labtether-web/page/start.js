const address = (id) => document.getElementById(id).href;
try {
  const { default: init } = await import(address("app-js"));
  await init({ module_or_path: fetch(address("app-wasm")) });
} catch (error) {
  console.error(error);
  document.getElementById("start").textContent =
    "LabTether did not start in this browser. Reload the page, or open it in a current Chrome, Edge, Firefox or Safari.";
}
