export const plural = (n: number, word: string, locale: string | null | false = "en-US") => `${locale === false ? n : n.toLocaleString(locale ?? undefined)} ${word}${n === 1 ? "" : "s"}`;
