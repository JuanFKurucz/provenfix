// Lets an agent in the browser search these docs: https://webmachinelearning.github.io/webmcp/
(() => {
  const root = new URL("..", document.currentScript.src);
  const name = "search-provenfix-docs";
  const title = "Search the provenfix docs";
  const description =
    "Finds the sections of the provenfix documentation that have every word of the query. " +
    "Gives the title, the address and the first words of up to 10 sections. One or two words work best.";
  const inputSchema = {
    type: "object",
    properties: { query: { type: "string", minLength: 1, maxLength: 100, description: "The words to find" } },
    required: ["query"],
  };
  const text = { type: "string" };
  const result = { type: "object", properties: { title: text, url: text, text }, required: ["title", "url", "text"] };
  const outputSchema = {
    type: "object",
    properties: { results: { type: "array", maxItems: 10, items: result } },
    required: ["results"],
  };

  // In the index, a "<" that is not part of a tag is always written "&lt;".
  const plain = (markup) =>
    markup
      .replace(/<\/?code>/g, "")
      .replace(/<[^>]*>/g, " ")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&amp;/g, "&")
      .replace(/\s+/g, " ")
      .trim();

  async function execute({ query }, { signal } = {}) {
    if (typeof query !== "string" || query.length > 100) throw new TypeError("query must be a text of up to 100 characters");
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return { results: [] };
    const answer = await fetch(new URL("search/search_index.json", root), { signal });
    if (!answer.ok) throw new Error(`the search index answered ${answer.status}`);
    const inTitle = (section) => words.filter((word) => section.title.toLowerCase().includes(word)).length;
    const results = (await answer.json()).docs
      .map((doc) => ({ title: plain(doc.title), url: new URL(doc.location, root).href, text: plain(doc.text) }))
      .filter((section) => words.every((word) => `${section.title} ${section.text}`.toLowerCase().includes(word)))
      .sort((a, b) => inTitle(b) - inTitle(a))
      .slice(0, 10)
      .map((section) => ({ ...section, text: section.text.slice(0, 200) }));
    return { results };
  }

  if (window.toolManager) {
    const annotations = { effectHint: "none", outputTrustHint: "trusted", audienceHint: "user" };
    window.toolManager.registerTool({
      name,
      naturalLanguageProperties: { title, description, inputSchema, outputSchema, annotations },
      execute,
    });
  } else if (document.modelContext?.registerTool) {
    // The older form, which Chrome still has.
    const annotations = { readOnlyHint: true };
    document.modelContext.registerTool({ name, title, description, inputSchema, annotations, execute });
  }
})();
