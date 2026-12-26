//! Rule- and keyword-based drift classifier.
//!
//! Matches the active desktop window or browser tab against:
//! 1. Session-level allowlist overrides (`BelongsToTask`),
//! 2. The user's own rules for it ([`RulePin`]),
//! 3. Explicit keyword overlap with the `Session-Intent`,
//! 4. Built-in workflow tag profiles (`coding`, `writing`, `research`, …),
//! 5. DeepWork's built-in distraction filter lists (`crate::lists::LISTS`),
//! 6. Distraction title/path hints (shorts, reels, feeds, shopping checkout…).
//!
//! What the title means ([`super::semantic`]) may then change verdicts that aren't final.
//!
//! What was learned from earlier answers ([`super::weights`]) decides how long it
//! takes until a distraction is noticed, and about targets the rules don't know.

use std::collections::HashSet;

use crate::lists;
use crate::model::{domain_matches_set, is_protected_process};

use super::model::{
    ContextClassification, ContextSample, ContextSource, ScorerKind, TargetKind, normalize_app_id,
    normalize_domain,
};
use super::weights::{LearnedRules, RulePin, patience};

/// How much sooner a target pinned to "always check" is noticed.
const PINNED_PATIENCE: f64 = 0.5;
/// Learned weight from which a target unknown to the rules counts as a distraction.
const LEARNED_DRIFT_WEIGHT: f64 = -0.4;

/// Result of scoring a single [`ContextSample`].
#[derive(Debug, Clone, PartialEq)]
pub struct DriftScore {
    pub classification: ContextClassification,
    /// `0.0` = clearly on-task, `0.5` = neutral, `1.0` = strong distraction.
    pub score: f64,
    pub target_kind: TargetKind,
    pub target_key: String,
    pub display_label: String,
    pub is_search_query: bool,
    /// Multiplies the time until the hint and the question.
    pub patience: f64,
    pub scorer_kind: ScorerKind,
    /// Whether it was decided by the user or by what the target is, so that the title
    /// doesn't matter.
    pub is_final: bool,
}

/// English and German stopwords excluded from intent keyword extraction.
const STOPWORDS: &[&str] = &[
    // English
    "the", "and", "for", "with", "that", "this", "from", "into", "onto", "over", "under", "about",
    "your", "our", "their", "have", "has", "had", "will", "would", "could", "should", "make",
    "work", "task", "today", "some", "more", "less", "just", "then", "than", "when", "what",
    "where", "which", "while", "after", "before", "finish", "start", "continue", "session",
    // German
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einer", "einem", "einen", "eines",
    "und", "oder", "aber", "mit", "für", "fuer", "von", "vom", "zum", "zur", "bei", "aus", "auf",
    "über", "ueber", "unter", "nach", "vor", "durch", "gegen", "ohne", "nicht", "kein", "keine",
    "heute", "noch", "mal", "weiter", "fertig", "machen", "arbeiten", "aufgabe", "projekt",
];

/// Short technical acronyms kept even though they have only 2 characters.
const SHORT_TECH_TOKENS: &[&str] = &[
    "ai", "ml", "ui", "ux", "db", "go", "js", "ts", "ci", "cd", "pr", "qa", "os", "io", "ip", "vm",
    "k8", "py", "rs", "cv",
];

/// Words of a goal that say nothing about its topic. They are in too many titles
/// to excuse a known distraction, such as "Election results" on Reddit.
#[rustfmt::skip]
const GENERIC_GOAL_WORDS: &[&str] = &[
    // English
    "analyse", "analysis", "analyze", "answer", "answers", "best", "build", "chapter", "check",
    "compare", "create", "data", "day", "draft", "example", "experiment", "experiments", "final",
    "find", "first", "fix", "free", "guide", "help", "idea", "ideas", "improve", "investigate",
    "investigation", "last", "learn", "learning", "life", "list", "new", "news", "notes", "online",
    "page", "part", "plan", "planning", "post", "posts", "prepare", "question", "questions", "read",
    "reading", "report", "research", "result", "results", "review", "search", "section", "study",
    "test", "testing", "tests", "time", "tutorial", "update", "video", "videos", "website", "week",
    "write", "writing", "year",
    // German
    "analysieren", "antwort", "antworten", "auswerten", "auswertung", "beitrag", "bericht", "beste",
    "besten", "daten", "entwurf", "ergebnis", "ergebnisse", "erstellen", "experimente", "frage",
    "fragen", "hilfe", "idee", "ideen", "jahr", "kapitel", "leben", "lernen", "lesen", "liste",
    "neu", "neue", "neuen", "neues", "notizen", "planen", "planung", "prüfen", "recherche",
    "recherchieren", "schreiben", "seite", "studie", "suche", "suchen", "tag", "teil", "testen",
    "untersuchen", "untersuchung", "vergleich", "vergleichen", "vorbereiten", "vorbereitung",
    "woche", "zeit", "überarbeiten",
];

/// Built-in DeepWork filter lists whose entries count as prior distraction
/// signals during a Focus Coach session.
const DISTRACTION_LIST_IDS: &[&str] = &[
    "social",
    "video",
    "games",
    "news",
    "shopping",
    "rabbit_holes",
    "dating",
    "gambling",
    "adult",
    "chat",
];

/// How titles of calls and meetings start a word. Apps for chatting show them, too.
const MEETING_WORDS: &[&str] = &["meeting", "besprechung", "call", "anruf", "huddle"];

/// Browser process names whose desktop window is superseded by browser-extension
/// tab telemetry whenever a fresh tab event is available.
const BROWSER_APPS: &[&str] = &[
    "chrome",
    "chromium",
    "chromium-browser",
    "google-chrome",
    "msedge",
    "brave",
    "brave-browser",
    "vivaldi",
    "vivaldi-bin",
    "firefox",
    "firefox-esr",
    "librewolf",
    "zen",
    "opera",
    "arc",
    "safari",
];

/// Domains always treated as local/work infrastructure.
const LOCAL_WORK_DOMAINS: &[&str] = &["localhost", "127.0.0.1", "::1"];

/// Neutral/system desktop apps that should never trigger drift alerts.
const NEUTRAL_SYSTEM_APPS: &[&str] = &[
    "deepwork",
    "deepwork-daemon",
    "explorer",
    "finder",
    "nautilus",
    "dolphin",
    "thunar",
    "files",
    "settings",
    "systemsettings",
    "control",
    "taskmgr",
    "searchhost",
    "shellexperiencehost",
    "startmenuexperiencehost",
    "lockapp",
    "screenlocker",
    "1password",
    "bitwarden",
    "keepassxc",
];

/// Title/URL distraction hints when no intent keyword matches.
const DISTRACTION_TITLE_HINTS: &[&str] = &[
    "shorts",
    "reels",
    "tiktok",
    "livestream",
    "highlights",
    "memes",
    "gossip",
    "breaking news",
    "shopping cart",
    "warenkorb",
    "checkout",
    "kasse",
    "black friday",
    "flash sale",
];

struct TagProfile {
    tag: &'static str,
    domains: &'static [&'static str],
    apps: &'static [&'static str],
    keywords: &'static [&'static str],
    allow_chat_list: bool,
}

const TAG_PROFILES: &[TagProfile] = &[
    TagProfile {
        tag: "coding",
        domains: &[
            "github.com",
            "gitlab.com",
            "codeberg.org",
            "bitbucket.org",
            "docs.rs",
            "crates.io",
            "rust-lang.org",
            "stackoverflow.com",
            "stackexchange.com",
            "developer.mozilla.org",
            "npmjs.com",
            "pypi.org",
            "pkg.go.dev",
            "learn.microsoft.com",
            "devdocs.io",
            "linear.app",
            "atlassian.net",
        ],
        apps: &[
            "code",
            "code-insiders",
            "codium",
            "cursor",
            "zed",
            "windsurf",
            "nvim",
            "neovim",
            "vim",
            "helix",
            "emacs",
            "sublime_text",
            "idea",
            "idea64",
            "rustrover",
            "rustrover64",
            "clion",
            "clion64",
            "pycharm",
            "pycharm64",
            "goland",
            "webstorm",
            "devenv",
            "wt",
            "windowsterminal",
            "alacritty",
            "kitty",
            "wezterm",
            "wezterm-gui",
            "ghostty",
            "gnome-terminal",
            "konsole",
            "foot",
            "powershell",
            "pwsh",
            "cmd",
            "bash",
            "zsh",
            "fish",
            "docker",
            "postman",
            "insomnia",
        ],
        keywords: &[
            "code", "coding", "rust", "cargo", "git", "github", "gitlab", "commit", "pull",
            "request", "debug", "test", "compile", "build", "api", "docs", "terminal", "issue",
            "refactor", "schema", "sqlite", "function", "module", "crate",
        ],
        allow_chat_list: false,
    },
    TagProfile {
        tag: "writing",
        domains: &[
            "docs.google.com",
            "overleaf.com",
            "notion.so",
            "deepl.com",
            "linguee.de",
            "linguee.com",
            "duden.de",
            "languagetool.org",
            "scholar.google.com",
            "zotero.org",
            "grammarly.com",
            "word.cloud.microsoft",
        ],
        apps: &[
            "obsidian",
            "logseq",
            "typora",
            "winword",
            "soffice",
            "soffice.bin",
            "libreoffice",
            "writer",
            "zotero",
            "texstudio",
            "texmaker",
            "lyx",
            "scrivener",
            "ulysses",
            "iawriter",
            "notepad",
            "notepad++",
            "kate",
            "gedit",
        ],
        keywords: &[
            "thesis",
            "expose",
            "exposé",
            "paper",
            "draft",
            "entwurf",
            "kapitel",
            "chapter",
            "write",
            "writing",
            "schreiben",
            "edit",
            "überarbeiten",
            "ueberarbeiten",
            "essay",
            "article",
            "artikel",
            "blog",
            "report",
            "bericht",
            "zitat",
            "citation",
            "literatur",
            "markdown",
            "latex",
            "document",
            "dokument",
        ],
        allow_chat_list: false,
    },
    TagProfile {
        tag: "research",
        domains: &[
            "scholar.google.com",
            "arxiv.org",
            "pubmed.ncbi.nlm.nih.gov",
            "semanticscholar.org",
            "doi.org",
            "ieeexplore.ieee.org",
            "dl.acm.org",
            "springer.com",
            "link.springer.com",
            "sciencedirect.com",
            "jstor.org",
            "nature.com",
            "science.org",
            "wikipedia.org",
            "zotero.org",
            "connectedpapers.com",
            "researchgate.net",
            "docs.rs",
            "developer.mozilla.org",
        ],
        apps: &[
            "zotero",
            "obsidian",
            "logseq",
            "evince",
            "okular",
            "sumatrapdf",
            "acrobat",
            "acrord32",
            "foxitpdfreader",
            "mendeley",
            "jabref",
            "calibre",
        ],
        keywords: &[
            "paper",
            "study",
            "studie",
            "research",
            "recherche",
            "source",
            "quelle",
            "pdf",
            "journal",
            "review",
            "abstract",
            "citation",
            "literatur",
            "survey",
            "benchmark",
            "dataset",
            "analysis",
            "analyse",
        ],
        allow_chat_list: false,
    },
    TagProfile {
        tag: "design",
        domains: &[
            "figma.com",
            "dribbble.com",
            "behance.net",
            "fonts.google.com",
            "coolors.co",
            "canva.com",
            "miro.com",
            "excalidraw.com",
        ],
        apps: &[
            "figma",
            "inkscape",
            "gimp",
            "blender",
            "krita",
            "photoshop",
            "illustrator",
            "affinity",
            "penpot",
        ],
        keywords: &[
            "design",
            "layout",
            "mockup",
            "wireframe",
            "svg",
            "icon",
            "ui",
            "ux",
            "color",
            "font",
            "prototype",
            "figma",
        ],
        allow_chat_list: false,
    },
    TagProfile {
        tag: "communication",
        domains: &[
            "mail.google.com",
            "outlook.live.com",
            "outlook.office.com",
            "fastmail.com",
            "mail.proton.me",
            "calendar.google.com",
            "slack.com",
            "teams.microsoft.com",
            "meet.google.com",
            "zoom.us",
        ],
        apps: &[
            "thunderbird",
            "outlook",
            "olk",
            "slack",
            "teams",
            "ms-teams",
            "zoom",
            "geary",
            "evolution",
            "signal",
            "element",
        ],
        keywords: &[
            "mail",
            "email",
            "inbox",
            "posteingang",
            "reply",
            "antworten",
            "meeting",
            "call",
            "calendar",
            "kalender",
            "slack",
            "teams",
            "message",
            "nachricht",
        ],
        allow_chat_list: true,
    },
    TagProfile {
        tag: "admin",
        domains: &[
            "calendar.google.com",
            "notion.so",
            "linear.app",
            "trello.com",
            "todoist.com",
            "docs.google.com",
            "sheets.google.com",
        ],
        apps: &[
            "excel",
            "calc",
            "soffice",
            "soffice.bin",
            "obsidian",
            "thunderbird",
            "outlook",
        ],
        keywords: &[
            "invoice",
            "rechnung",
            "tax",
            "steuer",
            "budget",
            "plan",
            "planung",
            "schedule",
            "termin",
            "admin",
            "orga",
            "steuererklärung",
            "finance",
        ],
        allow_chat_list: false,
    },
];

/// Whether `app_id` belongs to a known web browser process.
pub fn is_browser_app(app_id: &str) -> bool {
    let Some(norm) = normalize_app_id(app_id) else {
        return false;
    };
    BROWSER_APPS.contains(&norm.as_str())
}

/// Extract normalized lowercase keywords from free text (intent or title).
pub fn extract_keywords(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
        let token = raw.trim_matches(['-', '_']).to_lowercase();
        let len = token.chars().count();
        if len < 2 {
            continue;
        }
        if len == 2 && !SHORT_TECH_TOKENS.contains(&token.as_str()) {
            continue;
        }
        if STOPWORDS.contains(&token.as_str()) {
            continue;
        }
        if seen.insert(token.clone()) {
            out.push(token);
        }
    }
    out
}

/// Detect whether a browser navigation looks like a search query page (used for
/// the Tab-Spiral heuristic).
pub fn is_search_url(domain: &str, url: Option<&str>, title: &str) -> bool {
    let domain = normalize_domain(domain).unwrap_or_default();
    let url_lower = url.unwrap_or_default().to_ascii_lowercase();
    let title_lower = title.to_lowercase();

    if domain.starts_with("google.")
        && (url_lower.contains("/search?")
            || title_lower.ends_with(" - google search")
            || title_lower.ends_with(" - google suche"))
    {
        return true;
    }
    if matches!(
        domain.as_str(),
        "duckduckgo.com"
            | "bing.com"
            | "search.brave.com"
            | "kagi.com"
            | "ecosia.org"
            | "startpage.com"
    ) && (url_lower.contains("q=")
        || url_lower.contains("/search")
        || title_lower.contains("search")
        || title_lower.contains("suche"))
    {
        return true;
    }
    if domain == "youtube.com" && url_lower.contains("/results?") {
        return true;
    }
    if domain == "reddit.com" && url_lower.contains("/search") {
        return true;
    }
    if domain.ends_with("wikipedia.org") && url_lower.contains("search=") {
        return true;
    }
    false
}

/// Pure rule/keyword drift scorer constructed once per Coach session.
#[derive(Debug, Clone)]
pub struct RuleDriftScorer {
    intent_keywords: Vec<String>,
    workflow_tag: Option<String>,
    distraction_domains: HashSet<&'static str>,
    distraction_apps: HashSet<String>,
    pub(super) learned: LearnedRules,
}

impl RuleDriftScorer {
    pub fn new(intent: &str, workflow_tag: Option<&str>) -> Self {
        let intent_keywords = extract_keywords(intent);
        let tag_norm = workflow_tag
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let profile = tag_norm.as_deref().and_then(find_profile);
        let allow_chat = profile.is_some_and(|p| p.allow_chat_list);

        let mut distraction_domains = HashSet::new();
        let mut distraction_apps = HashSet::new();
        for list in lists::LISTS {
            if !DISTRACTION_LIST_IDS.contains(&list.id) {
                continue;
            }
            if list.id == "chat" && allow_chat {
                continue;
            }
            // Rabbit holes include wikis; during explicit Research sessions, keep
            // Wikipedia / wikis out of the prior distraction set.
            if list.id == "rabbit_holes" && tag_norm.as_deref() == Some("research") {
                continue;
            }
            for &site in list.websites {
                distraction_domains.insert(site);
            }
            for app in list.apps {
                if let Some(norm) = normalize_app_id(app.rule) {
                    distraction_apps.insert(norm);
                }
            }
        }

        Self {
            intent_keywords,
            workflow_tag: tag_norm,
            distraction_domains,
            distraction_apps,
            learned: LearnedRules::new(workflow_tag, Vec::new()),
        }
    }

    pub fn intent_keywords(&self) -> &[String] {
        &self.intent_keywords
    }

    /// Score a foreground sample against the session intent, tag profile,
    /// built-in distraction lists, learned rules, and session-level allowlist
    /// overrides.
    pub fn score(
        &self,
        sample: &ContextSample,
        session_allowed: &HashSet<(TargetKind, String)>,
        now: f64,
    ) -> DriftScore {
        let (target_kind, target_key, display_label) = resolve_target(sample);
        let is_search = sample.source == ContextSource::Browser
            && sample
                .domain
                .as_deref()
                .is_some_and(|d| is_search_url(d, sample.url.as_deref(), &sample.title));
        let verdict = |classification, score| DriftScore {
            classification,
            score,
            target_kind,
            target_key: target_key.clone(),
            display_label: display_label.clone(),
            is_search_query: is_search,
            patience: 1.0,
            scorer_kind: ScorerKind::Rules,
            is_final: false,
        };
        let final_verdict = |classification, score| DriftScore {
            is_final: true,
            ..verdict(classification, score)
        };
        let learned_verdict = |classification, score, patience| DriftScore {
            patience,
            scorer_kind: ScorerKind::Learned,
            ..verdict(classification, score)
        };

        if target_key.is_empty() {
            return final_verdict(ContextClassification::Neutral, 0.4);
        }

        // 1. The session-level "Belongs to task" override always wins.
        if session_allowed.contains(&(target_kind, target_key.clone())) {
            return DriftScore {
                scorer_kind: ScorerKind::SessionOverride,
                ..final_verdict(ContextClassification::OnTask, 0.0)
            };
        }

        // 2. Protected system processes, DeepWork itself, or localhost.
        if is_system_app(target_kind, &target_key) {
            return final_verdict(ContextClassification::Neutral, 0.2);
        }
        if is_local_site(target_kind, &target_key) {
            return final_verdict(ContextClassification::OnTask, 0.1);
        }

        // 3. The user's own rule.
        let learned = self.learned.lookup(target_kind, &target_key, now);
        if let Some(pin) = learned.pin {
            let (classification, score, patience) = match pin {
                RulePin::Allow => (ContextClassification::OnTask, 0.05, 1.0),
                RulePin::Deny => (ContextClassification::Drift, 0.9, PINNED_PATIENCE),
            };
            return DriftScore {
                is_final: true,
                ..learned_verdict(classification, score, patience)
            };
        }

        let haystack = format!("{} {}", sample.title, target_key).to_lowercase();

        // 4. Built-in distraction list prior.
        let is_known_distraction = match target_kind {
            TargetKind::Domain => domain_matches_set(&target_key, &self.distraction_domains),
            TargetKind::App => self.distraction_apps.contains(&target_key),
            TargetKind::Session => false,
        };

        // A meeting is neither the task nor a distraction from it.
        let is_meeting = is_known_distraction
            && MEETING_WORDS
                .iter()
                .any(|word| starts_a_word(&haystack, word))
            && is_chat(target_kind, &target_key);

        // 5. Explicit overlap with the user's Session-Intent tokens. A known
        //    distraction needs a word about the topic.
        let intent_hits = if is_known_distraction {
            let topic = |kw: &&String| {
                !GENERIC_GOAL_WORDS.contains(&kw.as_str()) && starts_a_word(&haystack, kw)
            };
            self.intent_keywords.iter().filter(topic).count()
        } else {
            count_keyword_hits(&self.intent_keywords, &haystack)
        };

        // 6. Workflow-tag profile signals.
        let profile = self.workflow_tag.as_deref().and_then(find_profile);
        let tag_target_match = profile.is_some_and(|p| match target_kind {
            TargetKind::Domain => domain_in_slice(&target_key, p.domains),
            TargetKind::App => p.apps.contains(&target_key.as_str()),
            TargetKind::Session => false,
        });
        let tag_keyword_hits = profile.map_or(0, |p| count_str_hits(p.keywords, &haystack));

        let title_distraction_hint = DISTRACTION_TITLE_HINTS
            .iter()
            .any(|hint| haystack.contains(hint));

        // Combine signals conservatively to avoid false positives.
        let (classification, score) = if intent_hits >= 1 && !title_distraction_hint {
            // Direct match with the user's explicit session intent (even on
            // YouTube/Reddit if the intent mentions them or the exact topic).
            let score = if is_known_distraction && intent_hits == 1 {
                0.35
            } else {
                0.1
            };
            (ContextClassification::OnTask, score)
        } else if tag_target_match && !is_known_distraction {
            (ContextClassification::OnTask, 0.15)
        } else if is_meeting {
            return final_verdict(ContextClassification::Neutral, 0.4);
        } else if is_known_distraction {
            (ContextClassification::Drift, 0.85)
        } else if title_distraction_hint && intent_hits == 0 && !tag_target_match {
            (ContextClassification::Drift, 0.72)
        } else if tag_keyword_hits >= 1 {
            (ContextClassification::OnTask, 0.25)
        } else {
            (ContextClassification::Neutral, 0.45)
        };

        // 7. Earlier answers. They never make a known distraction harmless: then
        //    there would be no more questions, and no way to learn otherwise.
        match classification {
            ContextClassification::Drift if learned.weight != 0.0 => {
                learned_verdict(classification, score, patience(learned.weight))
            }
            ContextClassification::Neutral if learned.weight <= LEARNED_DRIFT_WEIGHT => {
                learned_verdict(ContextClassification::Drift, 0.7, patience(learned.weight))
            }
            // In case that its title is about a distraction.
            ContextClassification::Neutral => DriftScore {
                patience: patience(learned.weight),
                ..verdict(classification, score)
            },
            _ => verdict(classification, score),
        }
    }
}

/// Apps of the system, and DeepWork itself. They are neither work nor a distraction.
pub(super) fn is_system_app(kind: TargetKind, key: &str) -> bool {
    kind == TargetKind::App && (is_protected_process(key) || NEUTRAL_SYSTEM_APPS.contains(&key))
}

fn is_local_site(kind: TargetKind, key: &str) -> bool {
    kind == TargetKind::Domain && LOCAL_WORK_DOMAINS.contains(&key)
}

fn is_chat(kind: TargetKind, key: &str) -> bool {
    let mut chats = lists::LISTS.iter().filter(|list| list.id == "chat");
    chats.any(|list| match kind {
        TargetKind::Domain => domain_in_slice(key, list.websites),
        TargetKind::App => {
            let mut apps = list.apps.iter();
            apps.any(|app| normalize_app_id(app.rule).as_deref() == Some(key))
        }
        TargetKind::Session => false,
    })
}

/// Whether the user can make a rule for a target. For a browser only the page in
/// it counts.
pub fn can_have_rule(kind: TargetKind, key: &str) -> bool {
    kind != TargetKind::Session
        && !key.is_empty()
        && !is_system_app(kind, key)
        && !is_local_site(kind, key)
        && !(kind == TargetKind::App && is_browser_app(key))
}

fn find_profile(tag: &str) -> Option<&'static TagProfile> {
    TAG_PROFILES.iter().find(|p| p.tag == tag)
}

fn domain_in_slice(host: &str, domains: &[&str]) -> bool {
    domains
        .iter()
        .any(|&d| host == d || host.ends_with(&format!(".{d}")))
}

fn count_keyword_hits(keywords: &[String], haystack: &str) -> usize {
    keywords
        .iter()
        .filter(|kw| {
            kw.len() >= 3 && haystack.contains(kw.as_str())
                || kw.len() == 2 && has_word(haystack, kw)
        })
        .count()
}

fn count_str_hits(keywords: &[&str], haystack: &str) -> usize {
    keywords
        .iter()
        .filter(|&&kw| {
            kw.len() >= 3 && haystack.contains(kw) || kw.len() == 2 && has_word(haystack, kw)
        })
        .count()
}

fn has_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| part == word)
}

/// Whether a word in `haystack` starts with `keyword`, or is a short one like
/// "api": "rust" is in "Rust's borrow checker", but not in "trust".
fn starts_a_word(haystack: &str, keyword: &str) -> bool {
    haystack.match_indices(keyword).any(|(start, found)| {
        let (before, after) = (&haystack[..start], &haystack[start + found.len()..]);
        !before.ends_with(char::is_alphanumeric)
            && (keyword.len() > 3 || !after.starts_with(char::is_alphanumeric))
    })
}

fn resolve_target(sample: &ContextSample) -> (TargetKind, String, String) {
    if sample.source == ContextSource::Browser
        && let Some(domain) = sample.domain.as_deref().and_then(normalize_domain)
    {
        return (TargetKind::Domain, domain.clone(), domain);
    }
    if let Some(app) = sample.app_id.as_deref().and_then(normalize_app_id) {
        let label = sample
            .app_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&app)
            .to_string();
        return (TargetKind::App, app, label);
    }
    if let Some(domain) = sample.domain.as_deref().and_then(normalize_domain) {
        return (TargetKind::Domain, domain.clone(), domain);
    }
    (TargetKind::Session, String::new(), String::new())
}
