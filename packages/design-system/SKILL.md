---
name: gleanit-design
description: Use this skill to design or build anything in the GleanIt brand, a deep-indigo (#161827) interface in the eWave product-family palette, flat ground with 1px separators and no background light. Contains the tokens, component CSS, optical-response script, diagram grammar and a live specimen page, all extracted from the shipped UltraCode website.
user-invocable: true
---

Read `README.md` in this folder first, then `AGENTS.md` for the hard rules. Open `guidelines/components.md` before building UI and `guidelines/diagrams.md` before drawing any diagram. `Showcase.html` is the live reference: when unsure how something should look, match it.

For production code, import `styles.css` (or copy `tokens/`, `components/components.css` and `scripts/optics.js` into the project) and use the `--gleanit-*` tokens and `.gleanit-*` classes as they are. Do not restate the values by hand and do not invent new colours. The wordmark is "Glean" in `--gleanit-identity` and "It" in ink (`.gleanit-wordmark` + `.gleanit-wordmark-accent`).

For throwaway mocks, slides or prototypes, write static HTML that links `styles.css`, with `.gleanit-grain` as the first child of `<body>` and no optical horizon. Dark is the default. For daylight, set `<html data-theme="morning">`.

If invoked without further guidance, ask what is being built and who it is for, then act as the brand's designer and deliver HTML or production code as the situation needs.
