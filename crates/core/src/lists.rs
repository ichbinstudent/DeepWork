//! Built-in filter lists and importing domain lists.
//!
//! A block references lists by id (see `BlockConfig::lists`), so the
//! contents stay current when DeepWork is updated. Application entries use
//! the same rules as user-entered apps: process names (matched against the
//! command name and executable), desktop / Flatpak app ids, and the package
//! family names (Windows) and bundle ids (macOS) of apps.

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};

use crate::model::normalize_domain_cow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Linux,
    MacOs,
    Windows,
}

impl TargetOs {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Bitmask of operating systems targeted by a built-in filter list app rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platforms(u8);

impl Platforms {
    pub const LINUX: Self = Self(1 << 0);
    pub const MACOS: Self = Self(1 << 1);
    pub const WINDOWS: Self = Self(1 << 2);
    pub const ALL: Self = Self(Self::LINUX.0 | Self::MACOS.0 | Self::WINDOWS.0);
    pub const LINUX_MACOS: Self = Self(Self::LINUX.0 | Self::MACOS.0);
    pub const MACOS_WINDOWS: Self = Self(Self::MACOS.0 | Self::WINDOWS.0);

    pub const fn matches(self, os: TargetOs) -> bool {
        let bit = match os {
            TargetOs::Linux => Self::LINUX.0,
            TargetOs::MacOs => Self::MACOS.0,
            TargetOs::Windows => Self::WINDOWS.0,
        };
        (self.0 & bit) != 0
    }
}

/// An application rule inside a built-in [`FilterList`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppRule {
    pub rule: &'static str,
    pub platforms: Platforms,
    pub label: Option<&'static str>,
}

impl AppRule {
    pub const fn new(rule: &'static str, platforms: Platforms, label: &'static str) -> Self {
        Self {
            rule,
            platforms,
            label: Some(label),
        }
    }
}

const fn app(rule: &'static str, platforms: Platforms, label: &'static str) -> AppRule {
    AppRule::new(rule, platforms, label)
}

pub struct FilterList {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub websites: &'static [&'static str],
    pub apps: &'static [AppRule],
}

impl FilterList {
    /// Application rules targeting `os`.
    pub fn apps_for(&self, os: TargetOs) -> impl Iterator<Item = &'static AppRule> {
        self.apps.iter().filter(move |a| a.platforms.matches(os))
    }

    /// Application rules targeting the current operating system.
    pub fn apps_for_current_os(&self) -> impl Iterator<Item = &'static AppRule> {
        self.apps_for(TargetOs::current())
    }
}

const LINUX: Platforms = Platforms::LINUX;
const MACOS: Platforms = Platforms::MACOS;
const WINDOWS: Platforms = Platforms::WINDOWS;
const ALL: Platforms = Platforms::ALL;
const LINUX_MACOS: Platforms = Platforms::LINUX_MACOS;
const MACOS_WINDOWS: Platforms = Platforms::MACOS_WINDOWS;

pub const LISTS: &[FilterList] = &[
    FilterList {
        id: "social",
        name: "Social media",
        description: "Feeds, timelines and short videos",
        icon: "system-users-symbolic",
        websites: &[
            "facebook.com",
            "instagram.com",
            "x.com",
            "twitter.com",
            "tiktok.com",
            "reddit.com",
            "redd.it",
            "linkedin.com",
            "snapchat.com",
            "pinterest.com",
            "tumblr.com",
            "threads.net",
            "threads.com",
            "bsky.app",
            "mastodon.social",
            "9gag.com",
            "quora.com",
            "vk.com",
            "weibo.com",
            "imgur.com",
            "bereal.com",
            "lemmy.world",
        ],
        apps: &[
            app("org.kde.tokodon", LINUX, "Tokodon"),
            app("tokodon", LINUX, "Tokodon"),
            app("dev.geopjr.Tuba", LINUX, "Tuba"),
            app("tuba", LINUX, "Tuba"),
            // Windows and macOS
            app("BytedancePte.Ltd.TikTok_6yccndn6064se", WINDOWS, "TikTok"),
            app("Facebook.InstagramBeta_8xx8rvfyw5nnt", WINDOWS, "Instagram"),
            app("FACEBOOK.FACEBOOK_8xx8rvfyw5nnt", WINDOWS, "Facebook"),
            app("9E2F88E3.TWITTER_wgeqdkkx372wm", WINDOWS, "X (Twitter)"),
            app(
                "7EE7776C.LinkedInforWindows_w1wdnht996qgy",
                WINDOWS,
                "LinkedIn",
            ),
        ],
    },
    FilterList {
        id: "chat",
        name: "Chat & messaging",
        description: "Discord, WhatsApp, Telegram, Slack and friends",
        icon: "chat-message-new-symbolic",
        websites: &[
            "discord.com",
            "discordapp.com",
            "discord.gg",
            "web.whatsapp.com",
            "web.telegram.org",
            "messenger.com",
            "slack.com",
            "teams.microsoft.com",
            "teams.live.com",
            "chat.google.com",
            "app.element.io",
            "signal.org",
        ],
        apps: &[
            app("discord", ALL, "Discord"),
            app("com.discordapp.Discord", LINUX, "Discord"),
            app("vesktop", ALL, "Vesktop"),
            app("dev.vencord.Vesktop", LINUX, "Vesktop"),
            app("telegram-desktop", LINUX, "Telegram"),
            app("org.telegram.desktop", LINUX, "Telegram"),
            app("signal-desktop", LINUX, "Signal"),
            app("org.signal.Signal", LINUX, "Signal"),
            app("slack", ALL, "Slack"),
            app("com.slack.Slack", LINUX, "Slack"),
            app("teams-for-linux", LINUX, "Teams for Linux"),
            app(
                "com.github.IsmaelMartinez.teams_for_linux",
                LINUX,
                "Teams for Linux",
            ),
            app("element-desktop", LINUX, "Element"),
            app("im.riot.Riot", LINUX, "Element"),
            app("whatsapp-for-linux", LINUX, "WhatsApp for Linux"),
            app(
                "com.github.eneshecan.WhatsAppForLinux",
                LINUX,
                "WhatsApp for Linux",
            ),
            app("zapzap", LINUX, "ZapZap"),
            app("com.rtosta.zapzap", LINUX, "ZapZap"),
            app("fractal", LINUX, "Fractal"),
            app("org.gnome.Fractal", LINUX, "Fractal"),
            app("ferdium", ALL, "Ferdium"),
            app("org.ferdium.Ferdium", LINUX, "Ferdium"),
            // Windows and macOS
            app("com.hnc.Discord", MACOS, "Discord"),
            app("telegram", MACOS_WINDOWS, "Telegram"),
            app("ru.keepcoder.Telegram", MACOS, "Telegram"),
            app("signal", MACOS_WINDOWS, "Signal"),
            app("org.whispersystems.signal-desktop", MACOS, "Signal"),
            app("com.tinyspeck.slackmacgap", MACOS, "Slack"),
            app("whatsapp", MACOS_WINDOWS, "WhatsApp"),
            app(
                "5319275A.WhatsAppDesktop_cv1g1gvanyjgm",
                WINDOWS,
                "WhatsApp",
            ),
            app("net.whatsapp.WhatsApp", MACOS, "WhatsApp"),
            app("ms-teams", WINDOWS, "Microsoft Teams"),
            app("teams", MACOS_WINDOWS, "Microsoft Teams"),
            app("com.microsoft.teams2", MACOS, "Microsoft Teams"),
            app("element", MACOS_WINDOWS, "Element"),
            app("FACEBOOK.317180B0BB486_8xx8rvfyw5nnt", WINDOWS, "Messenger"),
            app("com.apple.MobileSMS", MACOS, "Messages"),
        ],
    },
    FilterList {
        id: "video",
        name: "Video & streaming",
        description: "YouTube, Twitch, Netflix and other streaming services",
        icon: "video-x-generic-symbolic",
        websites: &[
            "youtube.com",
            "youtu.be",
            "twitch.tv",
            "netflix.com",
            "vimeo.com",
            "disneyplus.com",
            "primevideo.com",
            "hulu.com",
            "max.com",
            "hbomax.com",
            "crunchyroll.com",
            "kick.com",
            "dailymotion.com",
            "paramountplus.com",
            "peacocktv.com",
            "joyn.de",
            "rumble.com",
            "nebula.tv",
            "wowtv.de",
            "zdf.de",
            "ardmediathek.de",
        ],
        apps: &[
            app("freetube", ALL, "FreeTube"),
            app("io.freetubeapp.FreeTube", LINUX, "FreeTube"),
            app("stremio", ALL, "Stremio"),
            app("com.stremio.Stremio", LINUX, "Stremio"),
            app("kodi", ALL, "Kodi"),
            app("tv.kodi.Kodi", LINUX, "Kodi"),
            app("plex", ALL, "Plex"),
            app("tv.plex.PlexDesktop", LINUX, "Plex"),
            app("grayjay", ALL, "Grayjay"),
            app("app.grayjay.Grayjay", LINUX, "Grayjay"),
            app("de.schmidhuberj.tubefeeder", LINUX, "Pipeline"),
            // Windows and macOS
            app("4DF9E0F8.Netflix_mcm4njqhnhss8", WINDOWS, "Netflix"),
            app(
                "AmazonVideo.PrimeVideo_pwbj9vvecjh7j",
                WINDOWS,
                "Prime Video",
            ),
            app("Disney.37853FC22B2CE_6rarf9sa4v8jt", WINDOWS, "Disney+"),
            app("com.apple.TV", MACOS, "Apple TV"),
        ],
    },
    FilterList {
        id: "music",
        name: "Music streaming",
        description: "Spotify, SoundCloud and other music services",
        icon: "audio-headphones-symbolic",
        websites: &[
            "spotify.com",
            "music.youtube.com",
            "soundcloud.com",
            "deezer.com",
            "tidal.com",
            "music.apple.com",
            "pandora.com",
            "bandcamp.com",
            "music.amazon.com",
        ],
        apps: &[
            app("spotify", ALL, "Spotify"),
            app("com.spotify.Client", LINUX, "Spotify"),
            app("tidal-hifi", LINUX, "TIDAL Hi-Fi"),
            app("com.mastermindzh.tidal-hifi", LINUX, "TIDAL Hi-Fi"),
            app("ncspot", LINUX_MACOS, "ncspot"),
            app("io.github.hrkfdn.ncspot", LINUX, "ncspot"),
            app("dev.alextren.Spot", LINUX, "Spot"),
            app("deezer-desktop", LINUX, "Deezer"),
            // Windows and macOS
            app("tidal", MACOS_WINDOWS, "TIDAL"),
            app("com.tidal.desktop", MACOS, "TIDAL"),
            app("deezer", MACOS_WINDOWS, "Deezer"),
            app("com.deezer.deezer-desktop", MACOS, "Deezer"),
            app("itunes", WINDOWS, "iTunes"),
            app(
                "AppleInc.AppleMusicWin_nzyj5cx40ttqa",
                WINDOWS,
                "Apple Music",
            ),
            app("com.apple.Music", MACOS, "Apple Music"),
            app("amazon music", MACOS_WINDOWS, "Amazon Music"),
            app("com.amazon.music", MACOS, "Amazon Music"),
        ],
    },
    FilterList {
        id: "games",
        name: "Games",
        description: "Game launchers (incl. Minecraft and modding launchers), stores and browser games",
        icon: "input-gaming-symbolic",
        websites: &[
            "store.steampowered.com",
            "steamcommunity.com",
            "epicgames.com",
            "gog.com",
            "roblox.com",
            "chess.com",
            "lichess.org",
            "miniclip.com",
            "poki.com",
            "crazygames.com",
            "itch.io",
            "coolmathgames.com",
            "kongregate.com",
            "armorgames.com",
            "battle.net",
            "geoguessr.com",
            "agar.io",
            "slither.io",
            "neal.fun",
            // Minecraft
            "minecraft.net",
            "modrinth.com",
            "curseforge.com",
            "planetminecraft.com",
            "hypixel.net",
            "namemc.com",
            "minecraft.wiki",
            "mcmod.cn",
            "technicpack.net",
        ],
        apps: &[
            app("steam", ALL, "Steam"),
            app("steamwebhelper", ALL, "Steam"),
            app("com.valvesoftware.Steam", LINUX, "Steam"),
            app("lutris", LINUX, "Lutris"),
            app("net.lutris.Lutris", LINUX, "Lutris"),
            app("heroic", ALL, "Heroic Games Launcher"),
            app(
                "com.heroicgameslauncher.hgl",
                LINUX,
                "Heroic Games Launcher",
            ),
            app("minecraft-launcher", LINUX, "Minecraft Launcher"),
            app("com.mojang.Minecraft", LINUX, "Minecraft Launcher"),
            app("prismlauncher", ALL, "Prism Launcher"),
            app("org.prismlauncher.PrismLauncher", LINUX, "Prism Launcher"),
            app("retroarch", ALL, "RetroArch"),
            app("org.libretro.RetroArch", LINUX, "RetroArch"),
            app("itch", ALL, "itch"),
            app("io.itch.itch", LINUX, "itch"),
            app("sober", LINUX, "Sober"),
            app("org.vinegarhq.Sober", LINUX, "Sober"),
            app("faugus-launcher", LINUX, "Faugus Launcher"),
            app("io.github.Faugus.faugus-launcher", LINUX, "Faugus Launcher"),
            // Minecraft launchers
            app("ModrinthApp", ALL, "Modrinth App"),
            app("modrinth-app", LINUX, "Modrinth App"),
            app("com.modrinth.ModrinthApp", LINUX, "Modrinth App"),
            app("curseforge", ALL, "CurseForge"),
            app("atlauncher", ALL, "ATLauncher"),
            app("com.atlauncher.ATLauncher", LINUX, "ATLauncher"),
            app("gdlauncher", ALL, "GDLauncher"),
            app("io.gdevs.GDLauncher", LINUX, "GDLauncher"),
            app("multimc", ALL, "MultiMC"),
            app("org.multimc.MultiMC", LINUX, "MultiMC"),
            app("polymc", ALL, "PolyMC"),
            app("org.polymc.PolyMC", LINUX, "PolyMC"),
            app("fjordlauncher", ALL, "Fjord Launcher"),
            app("io.unmojang.FjordLauncher", LINUX, "Fjord Launcher"),
            app("elyprismlauncher", ALL, "ElyPrismLauncher"),
            app("hmcl", ALL, "HMCL"),
            app("ftb-app", ALL, "FTB App"),
            app("ftbapp", ALL, "FTB App"),
            app("technic-launcher", ALL, "Technic Launcher"),
            app(
                "mcpelauncher-ui-qt",
                LINUX_MACOS,
                "Minecraft Bedrock Launcher",
            ),
            app(
                "mcpelauncher-client",
                LINUX_MACOS,
                "Minecraft Bedrock Launcher",
            ),
            app("io.mrarm.mcpelauncher", LINUX, "Minecraft Bedrock Launcher"),
            // Java launchers and the game itself, however it was started
            app("cmd:tlauncher", ALL, "TLauncher"),
            app("cmd:sklauncher", ALL, "SKlauncher"),
            app("cmd:net.minecraft.client.main.Main", ALL, "Minecraft"),
            app(
                "cmd:net.fabricmc.loader.impl.launch.knot.KnotClient",
                ALL,
                "Minecraft",
            ),
            app(
                "cmd:org.quiltmc.loader.impl.launch.knot.KnotClient",
                ALL,
                "Minecraft",
            ),
            app(
                "cmd:cpw.mods.bootstraplauncher.BootstrapLauncher",
                ALL,
                "Minecraft",
            ),
            app("cmd:net.minecraft.launchwrapper.Launch", ALL, "Minecraft"),
            // Windows and macOS
            app("epicgameslauncher", MACOS_WINDOWS, "Epic Games Launcher"),
            app(
                "com.epicgames.EpicGamesLauncher",
                MACOS,
                "Epic Games Launcher",
            ),
            app("battle.net", MACOS_WINDOWS, "Battle.net"),
            app("net.battle.app", MACOS, "Battle.net"),
            app("riotclientservices", WINDOWS, "Riot Client"),
            app("leagueclient", MACOS_WINDOWS, "League of Legends"),
            app("leagueclientux", MACOS_WINDOWS, "League of Legends"),
            app("eadesktop", WINDOWS, "EA App"),
            app("ubisoftconnect", WINDOWS, "Ubisoft Connect"),
            app("upc", WINDOWS, "Ubisoft Connect"),
            app("galaxyclient", MACOS_WINDOWS, "GOG Galaxy"),
            app("com.gog.galaxy", MACOS, "GOG Galaxy"),
            app("xboxpcapp", WINDOWS, "Xbox"),
            app("Microsoft.GamingApp_8wekyb3d8bbwe", WINDOWS, "Xbox"),
            app("robloxplayerbeta", WINDOWS, "Roblox"),
            app("com.roblox.RobloxPlayer", MACOS, "Roblox"),
            app("minecraftlauncher", WINDOWS, "Minecraft Launcher"),
            app(
                "Microsoft.4297127D64EC6_8wekyb3d8bbwe",
                WINDOWS,
                "Minecraft Launcher",
            ),
            app("minecraft.windows", WINDOWS, "Minecraft"),
            app(
                "Microsoft.MicrosoftSolitaireCollection_8wekyb3d8bbwe",
                WINDOWS,
                "Microsoft Solitaire",
            ),
        ],
    },
    FilterList {
        id: "news",
        name: "News",
        description: "News sites and feed readers",
        icon: "x-office-document-symbolic",
        websites: &[
            "news.ycombinator.com",
            "cnn.com",
            "bbc.com",
            "bbc.co.uk",
            "nytimes.com",
            "theguardian.com",
            "foxnews.com",
            "washingtonpost.com",
            "reuters.com",
            "apnews.com",
            "nbcnews.com",
            "cnbc.com",
            "bloomberg.com",
            "huffpost.com",
            "buzzfeed.com",
            "dailymail.co.uk",
            "theverge.com",
            "spiegel.de",
            "bild.de",
            "zeit.de",
            "welt.de",
            "tagesschau.de",
            "n-tv.de",
            "focus.de",
            "sueddeutsche.de",
            "faz.net",
            "t-online.de",
            "heise.de",
            "golem.de",
            "derstandard.at",
            "orf.at",
        ],
        apps: &[
            app("newsflash", LINUX, "NewsFlash"),
            app("io.gitlab.news_flash.NewsFlash", LINUX, "NewsFlash"),
            app("gfeeds", LINUX, "Feeds"),
            app("org.gabmus.gfeeds", LINUX, "Feeds"),
            app("akregator", LINUX, "Akregator"),
            app("org.kde.akregator", LINUX, "Akregator"),
        ],
    },
    FilterList {
        id: "shopping",
        name: "Shopping",
        description: "Online stores and marketplaces",
        icon: "emoji-objects-symbolic",
        websites: &[
            "amazon.com",
            "amazon.de",
            "amazon.co.uk",
            "amazon.fr",
            "ebay.com",
            "ebay.de",
            "aliexpress.com",
            "etsy.com",
            "temu.com",
            "shein.com",
            "zalando.de",
            "otto.de",
            "idealo.de",
            "walmart.com",
            "target.com",
            "bestbuy.com",
            "wish.com",
            "kleinanzeigen.de",
            "vinted.com",
            "vinted.de",
            "mediamarkt.de",
            "geizhals.de",
            "mydealz.de",
        ],
        apps: &[],
    },
    FilterList {
        id: "email",
        name: "Email",
        description: "Webmail and mail apps, for when the inbox can wait",
        icon: "mail-unread-symbolic",
        websites: &[
            "mail.google.com",
            "gmail.com",
            "outlook.live.com",
            "outlook.office.com",
            "outlook.office365.com",
            "mail.yahoo.com",
            "mail.proton.me",
            "app.tuta.com",
            "gmx.net",
            "gmx.de",
            "web.de",
            "fastmail.com",
            "posteo.de",
            "mailbox.org",
        ],
        apps: &[
            app("thunderbird", ALL, "Thunderbird"),
            app("org.mozilla.Thunderbird", LINUX, "Thunderbird"),
            app("betterbird", ALL, "Betterbird"),
            app("eu.betterbird.Betterbird", LINUX, "Betterbird"),
            app("evolution", LINUX, "Evolution"),
            app("org.gnome.Evolution", LINUX, "Evolution"),
            app("geary", LINUX, "Geary"),
            app("org.gnome.Geary", LINUX, "Geary"),
            app("kmail", LINUX, "KMail"),
            app("org.kde.kmail2", LINUX, "KMail"),
            app("mailspring", ALL, "Mailspring"),
            app("com.getmailspring.Mailspring", LINUX, "Mailspring"),
            // Windows and macOS
            app("outlook", WINDOWS, "Outlook"),
            app("olk", WINDOWS, "Outlook"),
            app(
                "Microsoft.OutlookForWindows_8wekyb3d8bbwe",
                WINDOWS,
                "Outlook",
            ),
            app(
                "microsoft.windowscommunicationsapps_8wekyb3d8bbwe",
                WINDOWS,
                "Windows Mail",
            ),
            app("com.microsoft.Outlook", MACOS, "Outlook"),
            app("com.apple.mail", MACOS, "Apple Mail"),
            app("emclient", MACOS_WINDOWS, "eM Client"),
        ],
    },
    FilterList {
        id: "ai",
        name: "AI chatbots",
        description: "ChatGPT, Claude, Gemini and other assistants",
        icon: "applications-science-symbolic",
        websites: &[
            "chatgpt.com",
            "chat.openai.com",
            "claude.ai",
            "gemini.google.com",
            "copilot.microsoft.com",
            "perplexity.ai",
            "character.ai",
            "poe.com",
            "chat.deepseek.com",
            "grok.com",
            "chat.mistral.ai",
            "meta.ai",
        ],
        apps: &[
            // Windows and macOS
            app("chatgpt", WINDOWS, "ChatGPT"),
            app("OpenAI.ChatGPT-Desktop_2p2nqsd0c76g0", WINDOWS, "ChatGPT"),
            app("com.openai.chat", MACOS, "ChatGPT"),
            app("com.anthropic.claudefordesktop", MACOS, "Claude"),
            app(
                "Microsoft.Copilot_8wekyb3d8bbwe",
                WINDOWS,
                "Microsoft Copilot",
            ),
        ],
    },
    FilterList {
        id: "rabbitholes",
        name: "Rabbit holes",
        description: "Wikis, trivia and review sites that eat afternoons",
        icon: "accessories-dictionary-symbolic",
        websites: &[
            "wikipedia.org",
            "tvtropes.org",
            "fandom.com",
            "knowyourmeme.com",
            "imdb.com",
            "letterboxd.com",
            "goodreads.com",
            "medium.com",
            "substack.com",
            "producthunt.com",
        ],
        apps: &[],
    },
    FilterList {
        id: "dating",
        name: "Dating",
        description: "Dating sites and apps",
        icon: "face-wink-symbolic",
        websites: &[
            "tinder.com",
            "bumble.com",
            "hinge.co",
            "okcupid.com",
            "match.com",
            "badoo.com",
            "parship.de",
            "lovoo.com",
            "plentyoffish.com",
            "grindr.com",
            "elitepartner.de",
        ],
        apps: &[],
    },
    FilterList {
        id: "gambling",
        name: "Gambling",
        description: "Betting, casino and poker sites",
        icon: "emoji-activities-symbolic",
        websites: &[
            "bet365.com",
            "pokerstars.com",
            "draftkings.com",
            "fanduel.com",
            "williamhill.com",
            "betfair.com",
            "888.com",
            "888casino.com",
            "888poker.com",
            "bwin.com",
            "bwin.de",
            "unibet.com",
            "stake.com",
            "tipico.de",
            "tipico.com",
            "betway.com",
            "ladbrokes.com",
            "paddypower.com",
            "skybet.com",
            "betsson.com",
            "mrgreen.com",
            "leovegas.com",
            "interwetten.com",
            "betano.de",
            "betano.com",
            "bovada.lv",
            "roobet.com",
            "betmgm.com",
            "caesars.com",
            "partypoker.com",
            "ggpoker.com",
            "lottoland.com",
            "lotto.de",
        ],
        apps: &[],
    },
    FilterList {
        id: "adult",
        name: "Adult content",
        description: "Major adult sites. Import a full list for wider coverage.",
        icon: "emblem-important-symbolic",
        websites: &[
            "pornhub.com",
            "xvideos.com",
            "xnxx.com",
            "xhamster.com",
            "redtube.com",
            "youporn.com",
            "tube8.com",
            "spankbang.com",
            "onlyfans.com",
            "fansly.com",
            "chaturbate.com",
            "stripchat.com",
            "bongacams.com",
            "livejasmin.com",
            "cam4.com",
            "brazzers.com",
            "eporner.com",
            "txxx.com",
            "hqporner.com",
            "beeg.com",
            "porn.com",
            "xhamsterlive.com",
            "rule34.xxx",
            "e-hentai.org",
            "nhentai.net",
            "motherless.com",
            "tnaflix.com",
            "youjizz.com",
            "4tube.com",
            "manyvids.com",
            "clips4sale.com",
            "literotica.com",
            "camsoda.com",
            "myfreecams.com",
        ],
        apps: &[],
    },
    FilterList {
        id: "vpn",
        name: "VPNs & proxies",
        description: "VPN apps, Tor and web proxies that tunnel around blocks",
        icon: "network-vpn-symbolic",
        websites: &[
            "torproject.org",
            "protonvpn.com",
            "mullvad.net",
            "nordvpn.com",
            "expressvpn.com",
            "surfshark.com",
            "windscribe.com",
            "privateinternetaccess.com",
            "cyberghostvpn.com",
            "tunnelbear.com",
            "hide.me",
            "ivpn.net",
            "airvpn.org",
            "psiphon.ca",
            "getlantern.org",
            "hola.org",
            "urban-vpn.com",
            "browsec.com",
            "zenmate.com",
            "setupvpn.com",
            "vpnbook.com",
            "riseup.net",
            "croxyproxy.com",
            "croxyproxy.rocks",
            "proxysite.com",
            "kproxy.com",
            "hidester.com",
            "proxyium.com",
            "blockaway.net",
            "4everproxy.com",
            "plainproxies.com",
            "hidemy.name",
        ],
        apps: &[
            app("openvpn", ALL, "OpenVPN"),
            app("openvpn3", LINUX, "OpenVPN"),
            app("protonvpn", ALL, "Proton VPN"),
            app("protonvpn-app", LINUX, "Proton VPN"),
            app("cmd:proton.vpn.app", LINUX, "Proton VPN"),
            app("com.protonvpn.www", LINUX, "Proton VPN"),
            app("mullvad", ALL, "Mullvad VPN"),
            app("mullvad-gui", LINUX, "Mullvad VPN"),
            app("mullvad-vpn", LINUX, "Mullvad VPN"),
            app("nordvpn", ALL, "NordVPN"),
            app("expressvpn", ALL, "ExpressVPN"),
            app("windscribe", ALL, "Windscribe"),
            app("surfshark", ALL, "Surfshark"),
            app("piactl", ALL, "Private Internet Access"),
            app("pia-client", ALL, "Private Internet Access"),
            app("warp-cli", ALL, "Cloudflare WARP"),
            app("warp-taskbar", LINUX, "Cloudflare WARP"),
            app("riseup-vpn", ALL, "RiseupVPN"),
            app("calyx-vpn", ALL, "CalyxVPN"),
            app("psiphon", ALL, "Psiphon"),
            app("lantern", ALL, "Lantern"),
            app("tor", ALL, "Tor"),
            app("torbrowser-launcher", LINUX, "Tor Browser"),
            app("org.torproject.torbrowser-launcher", LINUX, "Tor Browser"),
            app(
                "com.github.micahflee.torbrowser-launcher",
                LINUX,
                "Tor Browser",
            ),
            app("cmd:tor-browser", LINUX, "Tor Browser"),
            app("i2p", ALL, "I2P"),
            app("i2pd", ALL, "I2P"),
            app("v2ray", ALL, "V2Ray"),
            app("xray", ALL, "Xray"),
            app("sing-box", ALL, "sing-box"),
            app("clash", ALL, "Clash"),
            app("clash-verge", ALL, "Clash Verge"),
            app("mihomo", ALL, "Mihomo"),
            app("nekoray", ALL, "NekoRay"),
            app("nekobox", ALL, "NekoBox"),
            app("hiddify", ALL, "Hiddify"),
            app("ss-local", ALL, "Shadowsocks"),
            app("sslocal", ALL, "Shadowsocks"),
            app("trojan", ALL, "Trojan"),
            app("naive", ALL, "NaiveProxy"),
            app("outline-client", ALL, "Outline"),
            // Windows and macOS
            app("openvpn-gui", WINDOWS, "OpenVPN"),
            app("openvpnconnect", MACOS_WINDOWS, "OpenVPN Connect"),
            app("wireguard", MACOS_WINDOWS, "WireGuard"),
            app("protonvpn.client", WINDOWS, "Proton VPN"),
            app("ch.protonvpn.mac", MACOS, "Proton VPN"),
            app("mullvad vpn", MACOS_WINDOWS, "Mullvad VPN"),
            app("net.mullvad.vpn", MACOS, "Mullvad VPN"),
            app("com.nordvpn.macos", MACOS, "NordVPN"),
            app("com.expressvpn.ExpressVPN", MACOS, "ExpressVPN"),
            app("tunnelbear", MACOS_WINDOWS, "TunnelBear"),
            app("cloudflare warp", MACOS_WINDOWS, "Cloudflare WARP"),
            app("v2rayn", WINDOWS, "v2rayN"),
            app("org.torproject.torbrowser", MACOS, "Tor Browser"),
            app("cmd:tor browser\\browser", WINDOWS, "Tor Browser"),
        ],
    },
    FilterList {
        id: "browsers",
        name: "Web browsers",
        description: "Close every browser, for offline deep work",
        icon: "web-browser-symbolic",
        websites: &[],
        apps: &[
            app("firefox", ALL, "Firefox"),
            app("firefox-bin", LINUX, "Firefox"),
            app("firefox-esr", LINUX, "Firefox"),
            app("org.mozilla.firefox", LINUX, "Firefox"),
            app("chrome", ALL, "Google Chrome"),
            app("google-chrome", LINUX, "Google Chrome"),
            app("com.google.Chrome", LINUX, "Google Chrome"),
            app("chromium", ALL, "Chromium"),
            app("org.chromium.Chromium", LINUX, "Chromium"),
            app("brave", ALL, "Brave"),
            app("com.brave.Browser", LINUX, "Brave"),
            app("msedge", ALL, "Microsoft Edge"),
            app("microsoft-edge", LINUX, "Microsoft Edge"),
            app("com.microsoft.Edge", LINUX, "Microsoft Edge"),
            app("vivaldi", ALL, "Vivaldi"),
            app("vivaldi-bin", LINUX, "Vivaldi"),
            app("com.vivaldi.Vivaldi", LINUX, "Vivaldi"),
            app("librewolf", ALL, "LibreWolf"),
            app("io.gitlab.librewolf-community", LINUX, "LibreWolf"),
            app("zen", ALL, "Zen Browser"),
            app("zen-bin", LINUX, "Zen Browser"),
            app("app.zen_browser.zen", LINUX, "Zen Browser"),
            app("epiphany", LINUX, "GNOME Web"),
            app("org.gnome.Epiphany", LINUX, "GNOME Web"),
            app("falkon", LINUX, "Falkon"),
            app("org.kde.falkon", LINUX, "Falkon"),
            app("opera", ALL, "Opera"),
            app("com.opera.Opera", LINUX, "Opera"),
            app("floorp", ALL, "Floorp"),
            app("one.ablaze.floorp", LINUX, "Floorp"),
            app("waterfox", ALL, "Waterfox"),
            app("net.waterfox.waterfox", LINUX, "Waterfox"),
            app("mullvad-browser", ALL, "Mullvad Browser"),
            app("torbrowser-launcher", LINUX, "Tor Browser"),
            app("org.torproject.torbrowser-launcher", LINUX, "Tor Browser"),
            app("qutebrowser", ALL, "qutebrowser"),
            app("org.qutebrowser.qutebrowser", LINUX, "qutebrowser"),
            // Windows and macOS
            app("com.apple.Safari", MACOS, "Safari"),
            app("com.microsoft.edgemac", MACOS, "Microsoft Edge"),
            app("com.operasoftware.Opera", MACOS, "Opera"),
            app("iexplore", WINDOWS, "Internet Explorer"),
            app("TheBrowserCompany.Arc_ttt1ap7aakyb4", WINDOWS, "Arc"),
            app("company.thebrowser.Browser", MACOS, "Arc"),
            app("duckduckgo", MACOS_WINDOWS, "DuckDuckGo"),
            app("com.duckduckgo.macos.browser", MACOS, "DuckDuckGo"),
        ],
    },
];

pub fn get(id: &str) -> Option<&'static FilterList> {
    LISTS.iter().find(|l| l.id == id)
}

/// Fast non-cryptographic hasher (FxHash) for local domain-list deduplication.
#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut hash = self.0;
        while bytes.len() >= 8 {
            let word = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let word = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
            bytes = &bytes[4..];
        }
        for &b in bytes {
            hash = (hash.rotate_left(5) ^ (b as u64)).wrapping_mul(K);
        }
        self.0 = hash;
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

fn is_ip_token(tok: &str) -> bool {
    matches!(tok, "0.0.0.0" | "127.0.0.1" | "::1" | "::") || tok.parse::<std::net::IpAddr>().is_ok()
}

fn process_line_tokens<'a, I: Iterator<Item = &'a str>>(
    mut tokens: I,
    seen: &mut HashSet<Cow<'a, str>, BuildHasherDefault<FastHasher>>,
    out: &mut Vec<String>,
) -> bool {
    const SKIP: &[&str] = &[
        "localhost",
        "localhost.localdomain",
        "local",
        "broadcasthost",
        "0.0.0.0",
    ];
    let Some(first) = tokens.next() else {
        return false;
    };
    let second = tokens.next();
    let skip_first = second.is_some() && is_ip_token(first);
    let mut any = false;
    for tok in (!skip_first)
        .then_some(first)
        .into_iter()
        .chain(second)
        .chain(tokens)
    {
        // "||example.com^$third-party" -> "example.com"
        let t = match tok.find('$') {
            Some(i) => &tok[..i],
            None => tok,
        }
        .trim_start_matches("||")
        .trim_end_matches('^');
        if t.is_empty() || (matches!(t.as_bytes()[0], b'l' | b'b' | b'0') && SKIP.contains(&t)) {
            continue;
        }
        if let Ok(d) = normalize_domain_cow(t) {
            any = true;
            match d {
                Cow::Borrowed(s) => {
                    if seen.insert(Cow::Borrowed(s)) {
                        out.push(s.to_owned());
                    }
                }
                Cow::Owned(s) => {
                    if !seen.contains(s.as_str()) {
                        seen.insert(Cow::Owned(s.clone()));
                        out.push(s);
                    }
                }
            }
        }
    }
    any
}

/// Parse a domain list in any common format and return the valid, unique
/// domains plus the number of non-empty lines that couldn't be used.
///
/// Understands plain domains, hosts files (`0.0.0.0 example.com`),
/// adblock rules (`||example.com^`), wildcards and URLs. Comments starting
/// with `#` or `!` are ignored.
pub fn parse_domain_list(text: &str) -> (Vec<String>, usize) {
    let est_cap = text.len() / 48;
    let mut seen: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_capacity_and_hasher(est_cap, BuildHasherDefault::default());
    let mut out = Vec::with_capacity(est_cap);
    let mut skipped = 0;
    for raw in text.lines() {
        let before_comment = match raw.find('#') {
            Some(i) => &raw[..i],
            None => raw,
        };
        let is_ascii = before_comment.is_ascii();
        let line = if is_ascii {
            before_comment.trim_ascii()
        } else {
            before_comment.trim()
        };
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            continue;
        }
        // Allow-list rules ("@@||…") are not blocks.
        if line.starts_with("@@") {
            skipped += 1;
            continue;
        }
        let any = if is_ascii {
            process_line_tokens(line.split_ascii_whitespace(), &mut seen, &mut out)
        } else {
            process_line_tokens(line.split_whitespace(), &mut seen, &mut out)
        };
        if !any {
            skipped += 1;
        }
    }
    (out, skipped)
}

#[cfg(test)]
mod tests;
