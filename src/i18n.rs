//! Translations through gettext. Strings are looked up in the `zaptide` domain.

use std::{path::Path, sync::OnceLock};

use ::gettext::Catalog;

use crate::settings::Language;

// System default keeps GNU gettext's locale negotiation. An explicit choice
// reads only ZapTide's catalogue, even on hosts with only the C locale.
static SELECTED: OnceLock<Catalog> = OnceLock::new();

/// Translates a ZapTide string using the interface language chosen at startup.
pub fn gettext(message: impl AsRef<str>) -> String {
    let message = message.as_ref();
    match SELECTED.get() {
        Some(catalog) => catalog.gettext(message).to_owned(),
        None => gettextrs::gettext(message),
    }
}

pub fn ngettext(singular: &str, plural: &str, count: usize) -> String {
    match SELECTED.get() {
        Some(catalog) => catalog.ngettext(singular, plural, count as u64).to_owned(),
        None => gettextrs::ngettext(singular, plural, count.min(u32::MAX as usize) as u32),
    }
}

pub(crate) fn pgettext(context: &str, message: &str) -> String {
    match SELECTED.get() {
        Some(catalog) => catalog.pgettext(context, message).to_owned(),
        None => gettextrs::pgettext(context, message),
    }
}

const DOMAIN: &str = "zaptide";

/// Binds the message catalogue. `ZAPTIDE_LOCALEDIR` overrides the install
/// location, which is useful for a build that has not been installed.
///
/// Call it once, before the program starts any other thread.
pub fn init() {
    init_for_language(Language::System);
}

/// Initializes the shared interface language before starting GTK or worker threads.
pub fn init_for_language(language: Language) {
    // SAFETY: setlocale is not thread-safe, and the contract above keeps this
    // the only thread running.
    let _ = unsafe { gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "") };
    let dir = std::env::var_os("ZAPTIDE_LOCALEDIR")
        .map(std::path::PathBuf::from)
        .or_else(|| option_env!("ZAPTIDE_LOCALEDIR").map(std::path::PathBuf::from))
        .or_else(|| {
            std::env::var_os("APPDIR")
                .map(|dir| std::path::PathBuf::from(dir).join("usr/share/locale"))
        })
        .unwrap_or_else(|| {
            // A Flatpak installs under /app instead of /usr.
            if crate::portal::sandboxed() {
                "/app/share/locale".into()
            } else {
                "/usr/share/locale".into()
            }
        });
    match selected_catalog(&dir, language) {
        Ok(Some(catalog)) => {
            let _ = SELECTED.set(catalog);
        }
        Ok(None) => {}
        Err(error) => log::warn!("could not load the selected interface catalogue: {error}"),
    }
    let _ = gettextrs::bindtextdomain(DOMAIN, dir);
    let _ = gettextrs::bind_textdomain_codeset(DOMAIN, "UTF-8");
    let _ = gettextrs::textdomain(DOMAIN);
}

fn selected_catalog(dir: &Path, language: Language) -> std::io::Result<Option<Catalog>> {
    let code = match language {
        Language::System => return Ok(None),
        Language::English => return Ok(Some(Catalog::empty())),
        Language::Spanish => "es",
        Language::German => "de",
        Language::Italian => "it",
        Language::PortugueseBrazil => "pt_BR",
        Language::Turkish => "tr_TR",
    };
    let file = std::fs::File::open(dir.join(code).join("LC_MESSAGES/zaptide.mo"))?;
    Catalog::parse(file)
        .map(Some)
        .map_err(std::io::Error::other)
}

#[cfg(test)]
pub(crate) fn select_catalog_for_test(dir: &Path, language: Language) {
    let catalog = selected_catalog(dir, language).unwrap().unwrap();
    assert!(SELECTED.set(catalog).is_ok());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires msgfmt to compile the source catalogues"]
    fn list_batch_details_translate_at_runtime() {
        if let Some(code) = std::env::var_os("ZAPTIDE_TEST_BATCH_LOCALE") {
            let language = match code.to_str().unwrap() {
                "pt_BR" => Language::PortugueseBrazil,
                "es" => Language::Spanish,
                "tr_TR" => Language::Turkish,
                _ => panic!("unexpected test language"),
            };
            let dir = std::env::var_os("ZAPTIDE_TEST_BATCH_DIR").unwrap();
            select_catalog_for_test(Path::new(&dir), language);
            assert_ne!(
                gettext("Could not add “{chat}”."),
                "Could not add “{chat}”."
            );
            assert_ne!(
                ngettext(
                    "{count} more chat omitted.",
                    "{count} more chats omitted.",
                    2
                ),
                "{count} more chats omitted."
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/po");
        for (code, language, first, omitted) in [
            (
                "pt_BR",
                Language::PortugueseBrazil,
                "Não foi possível adicionar “{chat}”.",
                "{count} conversas adicionais omitidas.",
            ),
            (
                "es",
                Language::Spanish,
                "No se pudo añadir «{chat}».",
                "Se omitieron {count} chats más.",
            ),
            (
                "tr_TR",
                Language::Turkish,
                "“{chat}” eklenemedi.",
                "{count} sohbet daha gösterilmedi.",
            ),
        ] {
            let folder = dir.path().join(code).join("LC_MESSAGES");
            std::fs::create_dir_all(&folder).unwrap();
            let status = std::process::Command::new("msgfmt")
                .args(["--check", "-o"])
                .arg(folder.join("zaptide.mo"))
                .arg(source.join(format!("{code}.po")))
                .status()
                .unwrap();
            assert!(status.success());
            let catalog = selected_catalog(dir.path(), language).unwrap().unwrap();
            assert_eq!(catalog.gettext("Could not add “{chat}”."), first);
            assert_ne!(catalog.gettext("Chat {number}"), "Chat {number}");
            assert!(catalog.gettext("Chat {number}").contains("{number}"));
            for key in [
                "Added “{chat}”.",
                "Removed “{chat}”.",
                "Could not remove “{chat}”.",
                "Adding “{chat}” was not attempted.",
                "Removing “{chat}” was not attempted.",
                "Adding “{chat}” was not confirmed.",
                "Removing “{chat}” was not confirmed.",
            ] {
                assert_ne!(catalog.gettext(key), key, "{code}: {key}");
                assert!(catalog.gettext(key).contains("{chat}"));
            }
            assert_eq!(
                catalog.ngettext(
                    "{count} more chat omitted.",
                    "{count} more chats omitted.",
                    2
                ),
                omitted
            );
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "i18n::tests::list_batch_details_translate_at_runtime",
                    "--ignored",
                ])
                .env("ZAPTIDE_TEST_BATCH_LOCALE", code)
                .env("ZAPTIDE_TEST_BATCH_DIR", dir.path())
                .status()
                .unwrap();
            assert!(child.success(), "{code} runtime gettext");
        }
    }

    #[test]
    #[ignore = "compile the .po catalogues into target/locale with msgfmt first"]
    fn explicit_languages_use_their_own_catalogues() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
        assert!(selected_catalog(&dir, Language::System).unwrap().is_none());
        let spanish = selected_catalog(&dir, Language::Spanish).unwrap().unwrap();
        assert_eq!(spanish.gettext("Updates"), "Novedades");
        assert_eq!(spanish.gettext("Status"), "Estado");
        assert_eq!(spanish.pgettext("updates section", "Status"), "Estados");
        let source = "Forward…";
        for (language, label) in [
            (Language::Spanish, "Reenviar…"),
            (Language::German, "Weiterleiten…"),
            (Language::Italian, "Inoltra…"),
            (Language::PortugueseBrazil, "Encaminhar…"),
            (Language::Turkish, "İlet…"),
            (Language::English, "Forward…"),
        ] {
            let catalog = selected_catalog(&dir, language).unwrap().unwrap();
            assert_eq!(catalog.gettext(source), label);
        }
        let source = "Show Window";
        for (language, label) in [
            (Language::Spanish, "Mostrar ventana"),
            (Language::PortugueseBrazil, "Mostrar janela"),
            (Language::Turkish, "Pencereyi göster"),
            (Language::English, "Show Window"),
        ] {
            let catalog = selected_catalog(&dir, language).unwrap().unwrap();
            assert_eq!(catalog.gettext(source), label);
        }
    }
}
