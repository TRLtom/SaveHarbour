/** Remove anything that looks like a secret. The backend does the same first. */
const RULES: Array<[RegExp, string]> = [
  [/([a-z][a-z0-9+.-]*:\/\/)[^/\s@]+@/gi, "$1[redacted]@"],
  [/\b(bearer|basic)\s+[a-z0-9+/=._~-]{8,}/gi, "$1 [redacted]"],
  [
    /([a-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|authorization|signature|credential)[a-z0-9_-]*["']?\s*[:=]\s*)(?!\[redacted)(?!(?:bearer|basic) \[redacted)("[^"]*"|'[^']*'|[^\s,;&}]+)/gi,
    "$1[redacted]",
  ],
  [/\b(?:AKIA|ASIA)[A-Z0-9]{16}\b/g, "[redacted]"],
];

export function redact(text: string): string {
  return RULES.reduce((t, [from, to]) => t.replace(from, to), text);
}
