mod common;

use harness_blast_radius::claude;
use harness_blast_radius::style::Style;

fn show(fixture: &str) -> String {
    common::run(fixture, |paths| {
        claude::show::render(&claude::resolve(paths.clone()), Style::PLAIN)
    })
}

#[test]
fn merge() {
    insta::assert_snapshot!(show("merge"));
}

#[test]
fn mcp() {
    insta::assert_snapshot!(show("mcp"));
}

#[test]
fn managed() {
    insta::assert_snapshot!(show("managed"));
}

#[test]
fn ignored() {
    insta::assert_snapshot!(show("ignored"));
}

#[test]
fn plugins() {
    insta::assert_snapshot!(show("plugins"));
}

#[test]
fn frontmatter() {
    insta::assert_snapshot!(show("frontmatter"));
}

#[test]
fn repo_plugins() {
    insta::assert_snapshot!(show("repo-plugins"));
}
