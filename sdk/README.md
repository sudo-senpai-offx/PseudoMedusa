# @pseudomedusa/sdk

Zero-dependency, fetch-only TypeScript/ESM client for the PseudoMedusa unified router. Target: **<3 KB gzipped**.

```ts
import Medusa from "@pseudomedusa/sdk";

const medusa = new Medusa("http://localhost:8080");

// Tier 0 incognito call — standardized capability contract
const res = await medusa.run("translate.text", { text: "Hello", to: "es" });
console.log(res.translatedText);

// Stream media/PDF straight through (never buffered in gateway RAM)
const stream = await medusa.stream("media.extract", { url: "https://..." });

// Client-first: manifest tells your app to run Squoosh/Excalidraw in-browser
const m = await medusa.manifest("image.compress");
```

Published by downstream apps as a dependency so they never bundle parsers, CDP drivers, or provider logic.
