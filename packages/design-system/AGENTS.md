# GleanIt — hard rules

These rules describe the default dark design. For explicit daylight use `<html data-theme="morning">` with `styles.css`: `tokens/morning.css` supplies the family light palette: ground `#F6F5F1`, ink `#1B1A17`, secondary `#5E5A52`, separator `#ECEAE4`, identity `#4950C2`. Both themes stay sans-serif. Keep those exceptions scoped; semantic signals retain their meaning.

1. **The default page is `#161827`** (eWave product-family dark ground). No automatic switch based on OS appearance.
2. **Two signal hues only.** Identity `#9097F5` (token `--gleanit-ice`, `#4950C2` in morning) and Tungsten Amber `#E5A03D`. No green or red, including for success and error states. The wordmark (`.gleanit-wordmark`) sets "Glean" in `--gleanit-identity` and "It" in ink, Sora 500, -0.02em; it appears in the nav bar and at most once in a display headline per page.
3. **Colour is meaning.** Identity (ice) = verified, active, automatic, done. Amber = a human speaking, needs a human, drift, manual. Never use either as decoration, and never as the only signal.
4. **No background light.** Product pages are flat ground: no optical horizon, no cone or band glow. Depth comes from 1px separators and whitespace. Specular lines are always 1px. The optical horizon stays only in `Showcase.html` as a specimen.
5. **Hairlines, not boxes.** No cards, no bordered tiles, no filled panels. Group with 1px separators (`#2A2C40` / low-alpha lines) and whitespace; use `.gleanit-rail` where cards would go.
6. **No bold.** Display and heading weight is 500. Weight 600 is for numbered pins only; the wordmark is 500. Never load 700 or above.
7. **The only solid is the brightest ink.** One `--gleanit-ink` primary button per view. Buttons are never pill-shaped, never coloured, never shadowed.
8. **One shadow, three blurs.** The popover shadow is the only shadow. Backdrop blur is allowed on the nav bar and the showcase stage, nowhere else.
9. **Only opacity and colour change.** 120–180ms. Nothing slides, scales, bounces or animates in. Honour `prefers-reduced-motion` by staying fully lit and still.
10. **Legibility first.** Body contrast at least 4.5:1, a visible focus ring on every control, generous leading. When atmosphere and readability conflict, readability wins.
11. **Use the tokens.** Take values from `tokens/` and classes from `components/components.css`. If something needed is missing, add it to the system and document it rather than hard-coding it in a product.
