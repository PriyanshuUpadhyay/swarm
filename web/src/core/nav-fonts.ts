export const FONT_SANS = ["swarm", "system", "helvetica", "avenir"] as const;
export const FONT_MONO = ["swarm", "system", "menlo", "monaco"] as const;
export type FontSansPreset = (typeof FONT_SANS)[number];
export type FontMonoPreset = (typeof FONT_MONO)[number];
/** Either a preset key (`FONT_SANS` / `FONT_MONO`) or an installed system font family name. */
export type FontSans = string;
export type FontMono = string;

const BAD_FONT_CHARS = /[\p{Cc}"'\\;{}<>]/u;

export function validFontChoice(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 128 && value.trim() === value && !BAD_FONT_CHARS.test(value);
}
