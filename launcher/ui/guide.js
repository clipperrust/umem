const query = document.getElementById("option-query");
const result = document.getElementById("option-result");
const groups = Array.from(document.querySelectorAll(".guide-group"), (group) => ({
  group,
  options: Array.from(group.querySelectorAll(".guide-options > div"), (row) => ({
    row,
    words: row.textContent.toLowerCase(),
  })),
}));

query.addEventListener("input", () => {
  const terms = query.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
  let matches = 0;
  for (const { group, options } of groups) {
    let groupMatches = 0;
    for (const { row, words } of options) {
      row.hidden = !terms.every((term) => words.includes(term));
      if (!row.hidden) groupMatches++;
    }
    group.hidden = groupMatches === 0;
    matches += groupMatches;
  }
  result.textContent = terms.length === 0 ? "" : matches === 0
    ? "No options match. Try a shorter search."
    : `${matches} option${matches === 1 ? "" : "s"} found.`;
});
document.getElementById("option-search").hidden = false;

async function showPresetCatalog(invoke) {
  const target = document.getElementById("live-preset-groups");
  let catalog;
  try {
    catalog = await invoke("tester_suite");
  } catch {
    return;
  }
  if (!catalog.length) return;
  for (const group of catalog) {
    const section = document.createElement("details");
    const title = document.createElement("summary");
    const list = document.createElement("dl");
    title.textContent = group.title;
    list.className = "guide-options";
    for (const test of group.cases) {
      const row = document.createElement("div");
      const name = document.createElement("dt");
      const instructions = document.createElement("dd");
      name.textContent = test.title;
      instructions.textContent = test.instructions;
      row.append(name, instructions);
      list.append(row);
    }
    section.append(title, list);
    target.append(section);
  }
  document.getElementById("live-preset-catalog").hidden = false;
}

const invoke = window.__TAURI__?.core?.invoke;
if (invoke) showPresetCatalog(invoke);
