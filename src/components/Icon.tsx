// Lucide icons (ISC, bundled under src/assets/icons).
//
// Vite inlines each SVG as a string (?raw); we paint it with
// currentColor so icons always follow the theme's text/accent colour.
// Unknown names render nothing rather than crashing a screen.

const modules = import.meta.glob<string>('../assets/icons/*.svg', {
  query: '?raw',
  import: 'default',
  eager: true,
});

const ICONS: Record<string, string> = {};
for (const [path, svg] of Object.entries(modules)) {
  const name = path.split('/').pop()?.replace(/\.svg$/, '') ?? '';
  if (name) ICONS[name] = svg;
}

export default function Icon({
  name,
  size = 18,
  className = '',
}: {
  name: string;
  size?: number;
  className?: string;
}) {
  const svg = ICONS[name];
  if (!svg) return null;
  return (
    <span
      className={`icon ${className}`}
      style={{ width: size, height: size }}
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
}
