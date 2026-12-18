import { existsSync, openSync, readSync, closeSync } from 'node:fs'
import { renderMermaidSVG } from 'beautiful-mermaid'
import { defineDocs, defineConfig } from 'fumadocs-mdx/config'

// Single docs collection: every .md/.mdx under content/docs/. Frontmatter `title` is
// required (Fumadocs renders it as the page heading); `description` is optional.
export const docs = defineDocs({
  dir: 'content/docs',
})

interface Node {
  type: string
  lang?: string | null
  meta?: string | null
  value?: string
  url?: string
  alt?: string | null
  children?: Node[]
}

// The docs text column at a desktop width. A wider diagram would scroll, so it fails the build.
const COLUMN_PX = 780

// A ```mermaid fence becomes an inline SVG at build time, so a page ships no diagram library.
// Its info string is the caption and the accessible name (docs-site/README.md). Colours are
// the site's own tokens, so a diagram follows light and dark.
function remarkDiagram() {
  const walk = (node: Node) => {
    node.children?.forEach((child, i, all) => {
      if (child.type === 'code' && child.lang === 'mermaid') all[i] = diagram(child)
      else walk(child)
    })
  }
  return walk
}

function diagram(node: Node): Node {
  const caption = node.meta?.trim()
  if (!caption) throw new Error(`a mermaid fence needs a caption:\n${node.value}`)
  const svg = renderMermaidSVG(node.value ?? '', {
    bg: 'var(--color-fd-background)',
    fg: 'var(--color-fd-foreground)',
    accent: 'var(--color-fd-primary)',
    muted: 'var(--color-fd-muted-foreground)',
    transparent: true,
    font: 'Geist Variable',
    padding: 24,
  })
    // The renderer imports its font from Google Fonts. The site serves Geist itself.
    .replace(/^\s*@import url\([^\n]*\n/m, '')
  const width = Number(svg.match(/ width="([\d.]+)"/)?.[1])
  if (!(width <= COLUMN_PX)) {
    throw new Error(`"${caption}" is ${Math.round(width)} px wide; the column is ${COLUMN_PX}. Go top-down or shorten labels.`)
  }
  return {
    type: 'mdxJsxFlowElement',
    name: 'Diagram',
    attributes: [
      { type: 'mdxJsxAttribute', name: 'svg', value: svg },
      { type: 'mdxJsxAttribute', name: 'caption', value: caption },
    ],
    children: [],
  } as Node
}

// A picture alone in its paragraph becomes a <Shot>. The build reads the PNG's size, so the page
// does not jump while it loads, and pairs `name.png` with `name.dark.png` when that file exists
// (docs-site/README.md, "Screenshots"). A missing file or a missing caption fails the build.
function remarkShot() {
  const walk = (node: Node) => {
    node.children?.forEach((child, i, all) => {
      const [only, more] = child.children ?? []
      if (child.type === 'paragraph' && only?.type === 'image' && !more) {
        all[i] = shot(only)
      } else if (child.type === 'image') {
        throw new Error(`a picture stands alone in its paragraph: ${child.url}`)
      } else walk(child)
    })
  }
  return walk
}

function shot(node: Node): Node {
  const src = node.url ?? ''
  if (!node.alt) throw new Error(`a picture needs a caption: ${src}`)
  if (!/^\/img\/.+\.png$/.test(src)) throw new Error(`a picture is a PNG under /img/: ${src}`)
  // Width and height are the two big-endian words after the IHDR tag, 16 bytes in.
  const head = Buffer.alloc(24)
  const fd = openSync(`public${src}`, 'r')
  readSync(fd, head, 0, 24, 0)
  closeSync(fd)
  const dark = src.replace(/\.png$/, '.dark.png')
  const attributes = {
    src,
    dark: existsSync(`public${dark}`) ? dark : undefined,
    caption: node.alt,
    width: String(head.readUInt32BE(16)),
    height: String(head.readUInt32BE(20)),
  }
  return {
    type: 'mdxJsxFlowElement',
    name: 'Shot',
    attributes: Object.entries(attributes)
      .filter(([, value]) => value !== undefined)
      .map(([name, value]) => ({ type: 'mdxJsxAttribute', name, value })),
    children: [],
  } as Node
}

// Global MDX options (remark/rehype). Default export is read by the fumadocs-mdx vite plugin.
export default defineConfig({
  mdxOptions: {
    // remarkShot owns every picture, so Fumadocs' own image plugin is off.
    remarkImageOptions: false,
    remarkPlugins: [remarkDiagram, remarkShot],
  },
})
