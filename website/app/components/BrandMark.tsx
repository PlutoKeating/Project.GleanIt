// GleanIt 的标志：内联 design/brand/gleanit-rounded.svg（与 /favicon.svg 同一份），页头不多一次请求。
// 换标志时按 design/brand/README.md 重出即可，这里不用改。
import source from "@brand/gleanit-rounded.svg?raw";

const inner = source.replace(/^<svg[^>]*>/u, "").replace(/<\/svg>\s*$/u, "");

export function BrandMark({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 1024 1024"
      width="32"
      height="32"
      aria-hidden="true"
      focusable="false"
      dangerouslySetInnerHTML={{ __html: inner }}
    />
  );
}
