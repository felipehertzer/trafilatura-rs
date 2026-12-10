use super::*;

#[test]
fn the_shipped_settings_are_read() {
    let config = Config::default();
    assert_eq!(config.get_int("MIN_EXTRACTED_SIZE"), Some(250));
    assert_eq!(config.get_int("min_output_size"), Some(1));
    assert_eq!(config.get_optional_int("MAX_TREE_SIZE"), None);
    assert_eq!(config.get_bool("EXTENSIVE_DATE_SEARCH"), Some(true));
    assert_eq!(config.get_float("SLEEP_TIME"), Some(5.0));
    assert_eq!(config.get("USER_AGENTS"), Some(""));
}

#[test]
fn continued_values_and_overrides() {
    let mut config = Config::default();
    config.read("[DEFAULT]\nUSER_AGENTS = \n    agent1\n    agent2\nMIN_OUTPUT_SIZE: 50\n# a comment\n");
    assert_eq!(config.get("USER_AGENTS"), Some("agent1\nagent2"));
    assert_eq!(config.get_int("MIN_OUTPUT_SIZE"), Some(50));
}
