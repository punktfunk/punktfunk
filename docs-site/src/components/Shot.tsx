// A screenshot, written as a plain markdown picture and built by remarkShot (source.config.ts).
// A capture holds two pixels for each CSS pixel. The picture is never wider than that size, so
// its text stays sharp, and never taller than the cap below, so a phone or a dialog does not
// fill the screen. `dark` is the
// same scene in the dark theme; the two swap with the site's theme.
export default function Shot({
  src,
  dark,
  caption,
  width,
  height,
}: {
  src: string
  dark?: string
  caption: string
  width: string
  height: string
}) {
  const picture = (file: string, show: string) => (
    <img
      src={file}
      alt={caption}
      width={width}
      height={height}
      loading="lazy"
      style={{ maxWidth: `min(100%, ${Number(width) / 2}px)` }}
      className={`${show} mx-auto h-auto max-h-[40rem] w-auto rounded-xl border`}
    />
  )
  return (
    <figure className="not-prose my-6">
      {picture(src, dark ? 'block dark:hidden' : 'block')}
      {dark && picture(dark, 'hidden dark:block')}
      <figcaption aria-hidden className="mt-2 text-center text-sm text-fd-muted-foreground">
        {caption}
      </figcaption>
    </figure>
  )
}
