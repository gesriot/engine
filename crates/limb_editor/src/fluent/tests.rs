use super::*;

const MANUAL: &str = "### The whole file

## People
# The one at the gate
guard-name   =   Guard
    .title = Captain

## Things

item-coin-name = Coin
# Said when it is found
item-coin-description =
    A coin.
    { $count ->
        [one] One.
       *[other] { $count }.
}


-brand = Alder
last = The end";

fn catalog(files: &[(&str, &str)]) -> Result<(tempfile::TempDir, Catalog)> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("locales/en");
    fs::create_dir_all(&folder)?;
    for (name, source) in files {
        fs::write(folder.join(name), source)?;
    }
    let catalog = Catalog::read(temp.path(), "en")?;
    Ok((temp, catalog))
}

fn only(changes: Vec<(PathBuf, Vec<u8>)>) -> Result<(String, String)> {
    let [(path, source)] = changes
        .try_into()
        .map_err(|_| anyhow!("one file must change"))?;
    let name = path.file_name().context("a name")?;
    Ok((
        name.to_string_lossy().into_owned(),
        String::from_utf8(source)?,
    ))
}

#[test]
fn only_the_text_of_the_message_changes() -> Result<()> {
    for ends in ["\n", "\r\n"] {
        let manual = MANUAL.replace('\n', ends);
        for (key, old, new) in [
            ("guard-name", "   =   Guard", " = Стража"),
            ("item-coin-name", " = Coin", " = Gold coin"),
            (
                "item-coin-description",
                " =
    A coin.
    { $count ->
        [one] One.
       *[other] { $count }.
}",
                " =
    Old.

    From the well.",
            ),
            ("last", " = The end", " = That is all"),
        ] {
            let (_temp, mut catalog) = catalog(&[("game.ftl", &manual)])?;
            let text = new
                .trim_start_matches(" =")
                .replace("\n    ", "\n")
                .trim()
                .to_owned();
            catalog.set(key, &text)?;
            assert_eq!(catalog.text(key).as_deref(), Some(text.as_str()));
            let (_, source) = only(catalog.into_changes())?;
            // The spaces around the name are not a part of the text.
            let new = if key == "guard-name" {
                "   = Стража"
            } else {
                new
            };
            let expected = manual.replace(
                &format!("{key}{}", old.replace('\n', ends)),
                &format!("{key}{}", new.replace('\n', ends)),
            );
            assert_ne!(expected, manual);
            assert_eq!(source, expected, "{key}");
        }
    }
    Ok(())
}

#[test]
fn a_new_text_goes_to_the_file_of_the_items() -> Result<()> {
    let (_temp, mut first) = catalog(&[("game.ftl", MANUAL)])?;
    assert_eq!(first.text("item-key-name"), None);
    first.set("item-key-name", "Key")?;
    first.set("item-key-description", "Opens\nthe gate")?;
    let (name, source) = only(first.into_changes())?;
    assert_eq!(name, "items.ftl");
    assert_eq!(
        source,
        "item-key-name = Key\nitem-key-description =\n    Opens\n    the gate\n"
    );
    // A file made by hand keeps what it has, also without a last newline.
    let (_temp, mut second) = catalog(&[("items.ftl", "# Mine\r\nold = Old")])?;
    second.set("new", "New")?;
    let (_, source) = only(second.into_changes())?;
    assert_eq!(source, "# Mine\r\nold = Old\r\nnew = New\r\n");
    // A new project has no folder for a language yet.
    let temp = tempfile::tempdir()?;
    assert_eq!(Catalog::read(temp.path(), "ru")?.text("old"), None);
    Ok(())
}

#[test]
fn a_text_that_would_change_something_else_is_refused() -> Result<()> {
    let (_temp, mut catalog) = catalog(&[("game.ftl", MANUAL)])?;
    for text in [
        "",
        "  ",
        "{ $count",
        "}",
        "A\n.title = B",
        "A\n[x] B",
        "A\n*b",
    ] {
        assert!(catalog.set("item-coin-name", text).is_err(), "{text:?}");
        assert!(catalog.set("item-new-name", text).is_err(), "{text:?}");
    }
    assert_eq!(catalog.text("item-coin-name").as_deref(), Some("Coin"));
    assert!(catalog.into_changes().is_empty());
    let (_temp, mut broken) = self::catalog(&[("game.ftl", "good = Good\nbad line\n")])?;
    assert_eq!(broken.text("good").as_deref(), Some("Good"));
    let error = broken
        .set("good", "Better")
        .expect_err("the file is broken");
    let error = format!("{error:#}");
    assert!(
        error.contains("game.ftl") && error.contains("line 2"),
        "{error}"
    );
    Ok(())
}
