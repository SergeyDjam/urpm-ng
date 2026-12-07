use urpm_core::config::UrpmiConfig;

#[test]
fn parse_basic_config() {
    let input = r#"
[options]
auto=yes
auto-update=no
[media]
Core https://example.com/core
Nonfree https://example.com/nonfree
"#;
    let cfg = UrpmiConfig::parse(input).unwrap();
    assert_eq!(cfg.media.len(), 2);
    assert_eq!(cfg.media[0].name, "Core");
    assert_eq!(cfg.media[0].url, "https://example.com/core");
    assert_eq!(cfg.global_options.get("auto"), Some(&"yes".to_string()));
}

#[test]
fn empty_config() {
    let input = "";
    let cfg = UrpmiConfig::parse(input).unwrap();
    assert!(cfg.media.is_empty());
    assert!(cfg.global_options.is_empty());
}

#[test]
fn media_without_url() {
    let input = "[media]\nsome_name";
    let cfg = UrpmiConfig::parse(input).unwrap();
    assert_eq!(cfg.media[0].name, "some_name");
    assert!(cfg.media[0].url.is_empty());
}

#[test]
fn parse_media_with_key_value_pairs() {
    let input = r#"
[media]
name=Core
url=https://example.com/core
"#;
    let cfg = UrpmiConfig::parse(input).unwrap();
    assert_eq!(cfg.media.len(), 1);
    assert_eq!(cfg.media[0].name, "Core");
    assert_eq!(cfg.media[0].url, "https://example.com/core");
}
