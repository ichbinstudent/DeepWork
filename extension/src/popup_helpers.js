const MAX_ERROR_LEN = 160;

/**
 * Strip control characters, collapse whitespace, and cap length so native-host
 * error text renders safely in the popup without layout overflow.
 */
export function sanitizeErrorMessage(raw) {
  if (typeof raw !== "string") {
    return "";
  }
  const cleaned = raw
    .replace(/[\u0000-\u001f\u007f]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!cleaned) {
    return "";
  }
  if (cleaned.length > MAX_ERROR_LEN) {
    return `${cleaned.slice(0, MAX_ERROR_LEN).trimEnd()}…`;
  }
  return cleaned;
}

/**
 * Map raw browser native messaging errors to plain-language guidance for
 * non-developer users while keeping the sanitized detail available.
 */
export function describeConnectionError(lastError) {
  const detail = sanitizeErrorMessage(lastError);
  const lower = detail.toLowerCase();

  let summary =
    "DeepWork isn't connected right now. Make sure the DeepWork app is running, then open Settings → Block page → Set up to pair this browser.";

  if (lower.includes("not found") || lower.includes("no such native application")) {
    summary =
      "This browser isn't paired with DeepWork yet. Copy your Extension ID below, then paste it in DeepWork Settings → Block page → Set up.";
  } else if (lower.includes("forbidden") || lower.includes("access") || lower.includes("denied")) {
    summary =
      "DeepWork refused this extension's connection. Copy your Extension ID below and re-pair in DeepWork Settings → Block page → Set up.";
  } else if (lower.includes("exited") || lower.includes("disconnected")) {
    summary =
      "The connection to the DeepWork app closed. Make sure DeepWork is running, then click Retry connection.";
  }

  return { summary, detail };
}
