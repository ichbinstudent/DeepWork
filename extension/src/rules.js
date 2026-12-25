/**
 * Pure rule matching, redirect safety validation, declarativeNetRequest rule
 * generation, and block-page formatting helpers for the DeepWork MV3 extension.
 *
 * Kept free of browser globals so it can be unit-tested directly under Node.js.
 */

export const DEFAULT_MAX_DYNAMIC_RULES = 4500;
export const DEFAULT_QUOTE = "It’ll still be there when your block ends.";

/**
 * Normalize a hostname: lowercase, trim whitespace, strip trailing dots and
 * IPv6 brackets.
 */
export function normalizeHost(raw) {
  if (typeof raw !== "string") {
    return "";
  }
  let h = raw.trim().toLowerCase();
  if (h.startsWith("[") && h.endsWith("]")) {
    h = h.slice(1, -1);
  }
  while (h.endsWith(".")) {
    h = h.slice(0, -1);
  }
  return h;
}

/**
 * Sanitize a hostname for display on the block page, matching
 * `crates/daemon/src/webfilter.rs`.
 */
export function sanitizeHostDisplay(raw) {
  const normalized = normalizeHost(raw);
  if (!normalized || normalized === "this site") {
    return "this site";
  }
  const host = normalized.replace(/[^a-z0-9.-]/g, "");
  return host || "this site";
}

/**
 * Returns `true` when `raw` represents a real hostname rather than empty text
 * or the `"this site"` placeholder.
 */
export function isKnownHost(raw) {
  const normalized = normalizeHost(raw);
  return Boolean(normalized && normalized !== "this site");
}

/**
 * Validate a navigation target URL for the block page Continue button using
 * the same protocol/credential/CRLF standards as `resolveSafeRedirect`.
 *
 * Falls back to `https://<fallbackHost>/` when `rawUrl` is missing or invalid
 * and `fallbackHost` is a known valid hostname. Returns `null` if neither
 * produces a safe HTTP/HTTPS URL.
 */
export function resolveSafeTargetUrl(rawUrl, fallbackHost = "") {
  if (typeof rawUrl === "string") {
    const cleaned = rawUrl.replace(/[\r\n]/g, "").trim();
    if (cleaned) {
      try {
        const parsed = new URL(cleaned);
        if (
          (parsed.protocol === "http:" || parsed.protocol === "https:") &&
          !parsed.username &&
          !parsed.password &&
          normalizeHost(parsed.hostname)
        ) {
          return parsed.href;
        }
      } catch {
        // Fall through to fallbackHost.
      }
    }
  }

  if (isKnownHost(fallbackHost)) {
    const sanitized = sanitizeHostDisplay(fallbackHost);
    if (sanitized && sanitized !== "this site") {
      try {
        const fallback = new URL(`https://${sanitized}/`);
        if (
          fallback.protocol === "https:" &&
          !fallback.username &&
          !fallback.password &&
          normalizeHost(fallback.hostname)
        ) {
          return fallback.href;
        }
      } catch {
        return null;
      }
    }
  }

  return null;
}

/**
 * Resolve live block-page context from an optional requested host, a tracked
 * per-tab navigation record, and the current daemon `ExtensionState`.
 */
export function resolveBlockContext({
  requestedHost = "",
  tracked = null,
  state = null,
  connected = false,
  now = Date.now() / 1000,
} = {}) {
  const reqHost = isKnownHost(requestedHost) ? normalizeHost(requestedHost) : "";
  const trackedHost = isKnownHost(tracked?.host) ? normalizeHost(tracked.host) : "";
  const trackedMatchesRequest =
    Boolean(tracked) &&
    (!reqHost ||
      (trackedHost && (hostMatches(trackedHost, reqHost) || hostMatches(reqHost, trackedHost))));

  const host = trackedMatchesRequest ? trackedHost || reqHost : reqHost;
  const targetUrl = resolveSafeTargetUrl(trackedMatchesRequest ? tracked?.url : null, host);
  const evalUrl = targetUrl || (host ? `https://${host}/` : null);

  let blocked = null;
  let meta = null;
  if (state) {
    if (!state.active) {
      blocked = false;
    } else if (evalUrl) {
      const decision = evaluateNavigation(evalUrl, state);
      blocked = Boolean(decision.blocked);
      meta = decision.blocked ? decision.meta || null : null;
    } else {
      blocked = true;
    }
  }

  return {
    blocked,
    host,
    targetUrl,
    meta,
    connected: Boolean(connected),
    now: typeof state?.now === "number" ? state.now : now,
  };
}

/**
 * Parse a DeepWork website rule into `{ raw, host, path, hasWildcardHost }`.
 *
 * Examples:
 * - `"reddit.com"` -> `{ host: "reddit.com", path: "", hasWildcardHost: false }`
 * - `"*.reddit.com"` -> `{ host: "reddit.com", path: "", hasWildcardHost: false }`
 * - `"reddit.com/r/rust"` -> `{ host: "reddit.com", path: "/r/rust", hasWildcardHost: false }`
 * - `"example.com/foo/*"` -> `{ host: "example.com", path: "/foo/*", hasWildcardHost: false }`
 */
export function parseRule(raw) {
  if (typeof raw !== "string") {
    return null;
  }
  let trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  // Strip optional scheme.
  const schemeIdx = trimmed.indexOf("://");
  if (schemeIdx !== -1) {
    trimmed = trimmed.slice(schemeIdx + 3);
  }
  // Strip leading "*." or "." wildcard prefix.
  if (trimmed.startsWith("*.")) {
    trimmed = trimmed.slice(2);
  } else if (trimmed.startsWith(".")) {
    trimmed = trimmed.slice(1);
  }

  let hostPart = trimmed;
  let pathPart = "";
  const slashIdx = trimmed.indexOf("/");
  if (slashIdx !== -1) {
    hostPart = trimmed.slice(0, slashIdx);
    pathPart = trimmed.slice(slashIdx);
  }

  // Strip optional port on hostPart.
  const colonIdx = hostPart.indexOf(":");
  if (colonIdx !== -1) {
    hostPart = hostPart.slice(0, colonIdx);
  }

  const host = normalizeHost(hostPart);
  if (!host) {
    return null;
  }

  // Normalize bare "/" to empty path (matches whole domain).
  if (pathPart === "/" || pathPart === "/*") {
    pathPart = "";
  }

  return {
    raw: raw.trim(),
    host,
    path: pathPart,
    hasWildcardHost: host.includes("*"),
  };
}

function escapeRegex(str) {
  return str.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * Check whether `host` matches a parsed rule's `patternHost`.
 * Bare domain `example.com` matches `example.com` and any `*.example.com`.
 */
export function hostMatches(host, patternHost) {
  const h = normalizeHost(host);
  const p = normalizeHost(patternHost);
  if (!h || !p) {
    return false;
  }
  if (!p.includes("*")) {
    return h === p || h.endsWith(`.${p}`);
  }
  const regexSrc = "^" + p.split("*").map(escapeRegex).join(".*") + "$";
  return new RegExp(regexSrc, "i").test(h);
}

/**
 * Check whether a URL pathname matches a parsed rule's `rulePath`.
 */
export function pathMatches(urlPath, rulePath) {
  if (!rulePath) {
    return true;
  }
  const path = urlPath || "/";
  if (rulePath.includes("*")) {
    const regexSrc = "^" + rulePath.split("*").map(escapeRegex).join(".*") + "$";
    return new RegExp(regexSrc).test(path);
  }
  if (rulePath.endsWith("/")) {
    return path.startsWith(rulePath);
  }
  return path === rulePath || path.startsWith(`${rulePath}/`);
}

/**
 * Check whether a parsed `URL` matches a raw DeepWork rule string.
 */
export function urlMatchesRule(parsedUrl, rawRule) {
  const rule = typeof rawRule === "string" ? parseRule(rawRule) : rawRule;
  if (!rule) {
    return false;
  }
  return hostMatches(parsedUrl.hostname, rule.host) && pathMatches(parsedUrl.pathname, rule.path);
}

/**
 * Returns `true` when `raw` is a slash-delimited regex pattern (`/pattern/`).
 */
export function isRegexPattern(raw) {
  return typeof raw === "string" && raw.length >= 2 && raw.startsWith("/") && raw.endsWith("/");
}

function wildcardToRegexSource(pattern) {
  return pattern.split("*").map(escapeRegex).join(".*");
}

function decodedUrlHref(parsedUrl) {
  try {
    const decoded = decodeURI(parsedUrl.href);
    return decoded !== parsedUrl.href ? decoded : null;
  } catch {
    return null;
  }
}

/**
 * Check whether a parsed `URL` matches an extension-enforced URL pattern
 * (`/regex/` or host/keyword wildcard such as `*gambling*` or `news*.com`).
 */
export function urlMatchesPattern(parsedUrl, rawPattern) {
  if (!parsedUrl || typeof rawPattern !== "string") {
    return false;
  }
  const trimmed = rawPattern.trim();
  if (!trimmed) {
    return false;
  }
  if (isRegexPattern(trimmed)) {
    const body = trimmed.slice(1, -1);
    if (!body) {
      return false;
    }
    try {
      const re = new RegExp(body, "i");
      if (re.test(parsedUrl.href)) {
        return true;
      }
      const decoded = decodedUrlHref(parsedUrl);
      return decoded !== null && re.test(decoded);
    } catch {
      return false;
    }
  }

  let s = trimmed;
  const schemeIdx = s.indexOf("://");
  if (schemeIdx !== -1) {
    s = s.slice(schemeIdx + 3);
  }
  const sepIdx = s.search(/[/?]/);
  if (sepIdx !== -1) {
    const hostPart = s.slice(0, sepIdx);
    const restPart = s.slice(sepIdx);
    const fullRest = (parsedUrl.pathname || "/") + (parsedUrl.search || "");
    const restRe = new RegExp(`^${wildcardToRegexSource(restPart)}$`, "i");
    if (!hostMatches(parsedUrl.hostname, hostPart)) {
      return false;
    }
    if (restRe.test(fullRest)) {
      return true;
    }
    try {
      const decodedRest = decodeURI(fullRest);
      return decodedRest !== fullRest && restRe.test(decodedRest);
    } catch {
      return false;
    }
  }

  if (s.startsWith("*") && s.endsWith("*")) {
    const re = new RegExp(wildcardToRegexSource(s), "i");
    if (re.test(parsedUrl.href)) {
      return true;
    }
    const decoded = decodedUrlHref(parsedUrl);
    return decoded !== null && re.test(decoded);
  }

  return hostMatches(parsedUrl.hostname, s);
}

/**
 * Convert an extension-enforced URL pattern (`/regex/` or host/keyword
 * wildcard) into an MV3 `declarativeNetRequest` RE2 `regexFilter`.
 * Returns `null` when the pattern should fall back to `webNavigation`.
 */
export function toDnrRegexFilter(rawPattern) {
  if (typeof rawPattern !== "string") {
    return null;
  }
  const trimmed = rawPattern.trim();
  if (!trimmed || trimmed.length > 512) {
    return null;
  }
  // MV3 DNR regexFilter requires printable ASCII.
  if (!/^[\x20-\x7e]+$/.test(trimmed)) {
    return null;
  }

  if (isRegexPattern(trimmed)) {
    const body = trimmed.slice(1, -1);
    if (!body) {
      return null;
    }
    // Reject lookarounds or backreferences unsupported by RE2.
    if (/\(\?[=!<]|\\[1-9]/.test(body)) {
      return null;
    }
    try {
      // Sanity-check syntax before emitting to DNR.
      new RegExp(body, "i");
    } catch {
      return null;
    }
    return body;
  }

  let s = trimmed;
  const schemeIdx = s.indexOf("://");
  if (schemeIdx !== -1) {
    s = s.slice(schemeIdx + 3);
  }
  if (!s.includes("*")) {
    return null;
  }

  const sepIdx = s.search(/[/?]/);
  if (sepIdx !== -1) {
    const hostPart = s.slice(0, sepIdx).toLowerCase();
    const restPart = s.slice(sepIdx);
    const hostRe = hostPart.split("*").map(escapeRegex).join("[^/]*");
    const restRe = restPart.split("*").map(escapeRegex).join(".*");
    const combined = `^https?://([^/]*\\.)?${hostRe}${restRe}$`;
    return combined.length <= 512 ? combined : null;
  }

  if (s.startsWith("*") && s.endsWith("*")) {
    const combined = `^https?://${wildcardToRegexSource(s)}`;
    return combined.length <= 512 ? combined : null;
  }

  const hostRe = s.toLowerCase().split("*").map(escapeRegex).join("[^/]*");
  const combined = `^https?://([^/]*\\.)?${hostRe}([:/]|$)`;
  return combined.length <= 512 ? combined : null;
}

// This computer. Blocks that allow only some websites don't cover it, like in
// the browser policies (`LOCAL_HOSTS` in `crates/daemon/src/browser.rs`).
const LOCAL_URL = "^https?://([^/?#@]*\\.)?(localhost|127\\.0\\.0\\.1|\\[::1\\])(:[0-9]+)?(/|$)";
const localUrlRegex = new RegExp(LOCAL_URL, "i");

/**
 * Compute a specificity score for a parsed rule so narrower path/subdomain
 * rules take precedence over broader parent rules.
 */
function ruleSpecificity(rule) {
  const pathLen = rule.path ? rule.path.replace(/\*+$/, "").length : 0;
  const hostLen = rule.host.replace(/\*/g, "").length;
  return pathLen * 1000 + hostLen;
}

/**
 * Resolve `ExtensionBlockMeta` for a matched rule or host from `state`.
 */
export function resolveMeta(state, host, matchedRule) {
  if (!state) {
    return null;
  }
  const ruleMeta = state.rule_meta || {};
  const domainMeta = state.domain_meta || {};

  if (matchedRule && ruleMeta[matchedRule]) {
    return ruleMeta[matchedRule];
  }
  const normalized = normalizeHost(host);
  if (!normalized) {
    return null;
  }
  // Walk up domain labels: sub.reddit.com -> reddit.com.
  const labels = normalized.split(".");
  for (let i = 0; i < labels.length; i += 1) {
    const candidate = labels.slice(i).join(".");
    if (domainMeta[candidate]) {
      return domainMeta[candidate];
    }
    if (ruleMeta[candidate]) {
      return ruleMeta[candidate];
    }
  }
  return null;
}

/**
 * Validate a configured redirect URL and ensure its target is not itself
 * blocked by `state`, matching `crates/daemon/src/webfilter.rs:L816-L835`.
 *
 * Returns the validated URL string or `null` when invalid or blocked.
 */
export function resolveSafeRedirect(rawUrl, state) {
  if (typeof rawUrl !== "string") {
    return null;
  }
  const cleaned = rawUrl.replace(/[\r\n]/g, "").trim();
  if (!cleaned) {
    return null;
  }
  let parsed;
  try {
    parsed = new URL(cleaned);
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return null;
  }
  if (parsed.username || parsed.password) {
    return null;
  }
  const targetHost = normalizeHost(parsed.hostname);
  if (!targetHost) {
    return null;
  }
  // Prevent redirect loops when the redirect destination is itself blocked.
  if (state && evaluateNavigation(cleaned, state, { skipRedirectCheck: true }).blocked) {
    return null;
  }
  return cleaned;
}

/**
 * Evaluate whether a top-level HTTP/HTTPS navigation to `urlString` should be
 * blocked under `state` (`ExtensionState` from the daemon).
 *
 * Returns `{ blocked: false }` or:
 * `{ blocked: true, host, url, meta, redirectUrl }`.
 */
export function evaluateNavigation(urlString, state, options = {}) {
  if (!state || !state.active || typeof urlString !== "string") {
    return { blocked: false };
  }
  let parsed;
  try {
    parsed = new URL(urlString);
  } catch {
    return { blocked: false };
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { blocked: false };
  }

  const host = normalizeHost(parsed.hostname);
  if (!host) {
    return { blocked: false };
  }

  // 1. Evaluate block-mode rules with path/subdomain exceptions.
  const blockedRules = Array.isArray(state.blocked_rules) ? state.blocked_rules : [];
  const exceptions = Array.isArray(state.exceptions) ? state.exceptions : [];

  let bestBlock = null;
  for (const raw of blockedRules) {
    const parsedRule = parseRule(raw);
    if (parsedRule && urlMatchesRule(parsed, parsedRule)) {
      if (!bestBlock || ruleSpecificity(parsedRule) > ruleSpecificity(bestBlock)) {
        bestBlock = parsedRule;
      }
    }
  }

  let bestException = null;
  if (bestBlock) {
    for (const raw of exceptions) {
      const parsedEx = parseRule(raw);
      if (parsedEx && urlMatchesRule(parsed, parsedEx)) {
        if (!bestException || ruleSpecificity(parsedEx) > ruleSpecificity(bestException)) {
          bestException = parsedEx;
        }
      }
    }
  }

  const blockedByBlocklist =
    bestBlock !== null &&
    (bestException === null || ruleSpecificity(bestException) < ruleSpecificity(bestBlock));

  if (blockedByBlocklist) {
    const meta = resolveMeta(state, host, bestBlock.raw);
    const redirectUrl = options.skipRedirectCheck
      ? null
      : resolveSafeRedirect(meta?.redirect_url, state);
    return {
      blocked: true,
      host,
      url: urlString,
      meta,
      redirectUrl,
    };
  }

  // 1b. Evaluate extension-enforced URL patterns (regex & host-keyword wildcards)
  // with pattern exceptions.
  const urlPatterns = Array.isArray(state.url_patterns) ? state.url_patterns : [];
  const urlPatternExceptions = Array.isArray(state.url_pattern_exceptions)
    ? state.url_pattern_exceptions
    : [];

  let matchedPattern = null;
  for (const raw of urlPatterns) {
    if (urlMatchesPattern(parsed, raw)) {
      matchedPattern = raw;
      break;
    }
  }
  if (matchedPattern !== null) {
    const exceptedByPattern = urlPatternExceptions.some((ex) => urlMatchesPattern(parsed, ex));
    if (!exceptedByPattern) {
      const meta = resolveMeta(state, host, matchedPattern);
      const redirectUrl = options.skipRedirectCheck
        ? null
        : resolveSafeRedirect(meta?.redirect_url, state);
      return {
        blocked: true,
        host,
        url: urlString,
        meta,
        redirectUrl,
      };
    }
  }

  // 2. Evaluate allowlist-mode blocks (fail-closed intersection).
  const allowlists = Array.isArray(state.allowlists) ? state.allowlists : [];
  for (const allowlist of allowlists) {
    const rules = Array.isArray(allowlist.rules) ? allowlist.rules : [];
    const allowed =
      localUrlRegex.test(parsed.origin) || rules.some((raw) => urlMatchesRule(parsed, raw));
    if (!allowed) {
      const meta = allowlist.meta || null;
      const redirectUrl = options.skipRedirectCheck
        ? null
        : resolveSafeRedirect(meta?.redirect_url, state);
      return {
        blocked: true,
        host,
        url: urlString,
        meta,
        redirectUrl,
      };
    }
  }

  return { blocked: false };
}

/**
 * Convert a parsed DeepWork rule to an MV3 `declarativeNetRequest` `urlFilter`.
 * Returns `null` if the rule cannot be faithfully represented in DNR.
 */
export function toDnrUrlFilter(parsedRule) {
  if (!parsedRule || !parsedRule.host || parsedRule.hasWildcardHost) {
    return null;
  }
  if (!parsedRule.path) {
    return `||${parsedRule.host}^`;
  }
  return `||${parsedRule.host}${parsedRule.path}`;
}

/**
 * Build the extension block-page URL with query parameters for immediate
 * zero-flicker rendering.
 */
export function buildBlockPageUrl(baseUrl, host, meta) {
  const url = new URL(baseUrl);
  const displayHost = sanitizeHostDisplay(host);
  url.searchParams.set("host", displayHost);
  if (meta) {
    if (meta.block_name) {
      url.searchParams.set("block", meta.block_name);
    }
    if (typeof meta.unblock_at === "number" && Number.isFinite(meta.unblock_at)) {
      url.searchParams.set("until", String(meta.unblock_at));
    }
    if (meta.break_available) {
      url.searchParams.set("break", "1");
    }
    if (meta.message && meta.message.trim()) {
      url.searchParams.set("msg", meta.message.trim());
    }
  }
  return url.toString();
}

/**
 * Parse block-page parameters from `location.search`.
 */
export function parseBlockPageParams(search) {
  const params = new URLSearchParams(search || "");
  const host = sanitizeHostDisplay(params.get("host") || "");
  const blockName = params.get("block") || "";
  const untilRaw = params.get("until");
  const untilNum = untilRaw !== null ? Number(untilRaw) : NaN;
  const unblockAt = Number.isFinite(untilNum) && untilNum > 0 ? untilNum : null;
  const breakAvailable = params.get("break") === "1";
  const message = (params.get("msg") || "").trim() || null;

  return {
    host,
    meta: blockName
      ? {
          block_name: blockName,
          unblock_at: unblockAt,
          break_available: breakAvailable,
          message,
        }
      : message
        ? {
            block_name: "",
            unblock_at: unblockAt,
            break_available: breakAvailable,
            message,
          }
        : null,
  };
}

/**
 * Build MV3 `declarativeNetRequest` dynamic rules from an `ExtensionState`.
 *
 * Returns `{ rules, overflow, needsWebNavigationFallback }`.
 * When `overflow` or `needsWebNavigationFallback` is true, the background
 * script relies on `webNavigation.onBeforeNavigate` to cover rules beyond the
 * DNR quota or multi-allowlist intersections.
 */
export function buildDynamicRules(state, blockPageBaseUrl, maxRules = DEFAULT_MAX_DYNAMIC_RULES) {
  if (!state || !state.active) {
    return { rules: [], overflow: false, needsWebNavigationFallback: false };
  }

  const rules = [];
  let nextId = 1;
  let overflow = false;
  let needsWebNavigationFallback = false;

  const pushRule = (rule) => {
    if (rules.length >= maxRules) {
      overflow = true;
      needsWebNavigationFallback = true;
      return false;
    }
    rules.push({ id: nextId, ...rule });
    nextId += 1;
    return true;
  };

  const parsedExceptions = (state.exceptions || []).map(parseRule).filter(Boolean);
  const parsedBlocked = (state.blocked_rules || []).map(parseRule).filter(Boolean);
  const allowlists = Array.isArray(state.allowlists) ? state.allowlists : [];

  // Single allowlist can be expressed in DNR with priority 1 catch-all +
  // priority 2 allow rules. Multiple allowlists require intersection evaluation
  // in webNavigation.onBeforeNavigate.
  if (allowlists.length === 1) {
    const al = allowlists[0];
    const safeRedirect = resolveSafeRedirect(al.meta?.redirect_url, state);
    const targetUrl = safeRedirect || buildBlockPageUrl(blockPageBaseUrl, "", al.meta);
    for (const schemeFilter of ["|http://", "|https://"]) {
      pushRule({
        priority: 1,
        action: { type: "redirect", redirect: { url: targetUrl } },
        condition: {
          urlFilter: schemeFilter,
          resourceTypes: ["main_frame"],
        },
      });
    }
    pushRule({
      priority: 2,
      action: { type: "allow" },
      condition: {
        regexFilter: LOCAL_URL,
        isUrlFilterCaseSensitive: false,
        resourceTypes: ["main_frame"],
      },
    });
    for (const rawAllowed of al.rules || []) {
      const parsed = parseRule(rawAllowed);
      const urlFilter = toDnrUrlFilter(parsed);
      if (!urlFilter) {
        needsWebNavigationFallback = true;
        continue;
      }
      pushRule({
        priority: 2,
        action: { type: "allow" },
        condition: {
          urlFilter,
          resourceTypes: ["main_frame"],
        },
      });
    }
  } else if (allowlists.length > 1) {
    needsWebNavigationFallback = true;
  }

  // Exceptions (priority 2, or 3 when an allowlist is active).
  const exceptionPriority = allowlists.length === 1 ? 4 : 2;
  for (const ex of parsedExceptions) {
    const urlFilter = toDnrUrlFilter(ex);
    if (!urlFilter) {
      needsWebNavigationFallback = true;
      continue;
    }
    pushRule({
      priority: exceptionPriority,
      action: { type: "allow" },
      condition: {
        urlFilter,
        resourceTypes: ["main_frame"],
      },
    });
  }

  // Blocked rules. If a blocked rule is strictly more specific than an
  // exception on the same host (e.g. allow parent, block child path), give it
  // a higher priority than the exception.
  for (const blk of parsedBlocked) {
    const urlFilter = toDnrUrlFilter(blk);
    if (!urlFilter) {
      needsWebNavigationFallback = true;
      continue;
    }
    const meta = resolveMeta(state, blk.host, blk.raw);
    const safeRedirect = resolveSafeRedirect(meta?.redirect_url, state);
    const targetUrl = safeRedirect || buildBlockPageUrl(blockPageBaseUrl, blk.host, meta);

    const overridesException = parsedExceptions.some(
      (ex) => hostMatches(blk.host, ex.host) && ruleSpecificity(blk) > ruleSpecificity(ex),
    );
    const baseBlockPriority = allowlists.length === 1 ? 3 : 1;
    const priority = overridesException ? exceptionPriority + 1 : baseBlockPriority;

    pushRule({
      priority,
      action: { type: "redirect", redirect: { url: targetUrl } },
      condition: {
        urlFilter,
        resourceTypes: ["main_frame"],
      },
    });
  }

  // Extension-enforced URL pattern exceptions (DNR regexFilter when compatible).
  const urlPatternExceptions = Array.isArray(state.url_pattern_exceptions)
    ? state.url_pattern_exceptions
    : [];
  for (const rawEx of urlPatternExceptions) {
    const regexFilter = toDnrRegexFilter(rawEx);
    if (!regexFilter) {
      needsWebNavigationFallback = true;
      continue;
    }
    pushRule({
      priority: exceptionPriority,
      action: { type: "allow" },
      condition: {
        regexFilter,
        isUrlFilterCaseSensitive: false,
        resourceTypes: ["main_frame"],
      },
    });
  }

  // Extension-enforced URL patterns (DNR regexFilter when compatible; falls back
  // to webNavigation.onBeforeNavigate otherwise).
  const urlPatterns = Array.isArray(state.url_patterns) ? state.url_patterns : [];
  const basePatternPriority = allowlists.length === 1 ? 3 : 1;
  for (const rawPat of urlPatterns) {
    const regexFilter = toDnrRegexFilter(rawPat);
    if (!regexFilter) {
      needsWebNavigationFallback = true;
      continue;
    }
    const meta = state.rule_meta?.[rawPat] || null;
    const safeRedirect = resolveSafeRedirect(meta?.redirect_url, state);
    const targetUrl = safeRedirect || buildBlockPageUrl(blockPageBaseUrl, "", meta);
    pushRule({
      priority: basePatternPriority,
      action: { type: "redirect", redirect: { url: targetUrl } },
      condition: {
        regexFilter,
        isUrlFilterCaseSensitive: false,
        resourceTypes: ["main_frame"],
      },
    });
  }

  return { rules, overflow, needsWebNavigationFallback };
}

/**
 * Format seconds for the block page's ring: `59:59` in the last hour, then hours and days.
 */
export function formatCountdown(totalSeconds) {
  const secs = Math.max(0, Math.ceil(totalSeconds));
  if (secs < 3600) {
    return `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
  }
  const hours = Math.floor(secs / 3600);
  return hours < 48
    ? `${hours}h ${Math.floor((secs % 3600) / 60)}m`
    : `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

/**
 * Format when a block ends: the time, or the day if that is more than a day away.
 */
export function formatEnd(unixSeconds, now = Date.now() / 1000) {
  return unixSeconds - now < 86_400
    ? formatTime(unixSeconds)
    : new Date(unixSeconds * 1000).toLocaleDateString("en-GB", { day: "numeric", month: "short" });
}

/**
 * Format a Unix timestamp (seconds) as local `HH:MM`.
 */
export function formatTime(unixSeconds) {
  if (typeof unixSeconds !== "number" || !Number.isFinite(unixSeconds) || unixSeconds <= 0) {
    return "";
  }
  const d = new Date(unixSeconds * 1000);
  if (Number.isNaN(d.getTime())) {
    return "";
  }
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}
