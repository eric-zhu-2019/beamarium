mod harness;

use beamarium_vim::Mode;
use harness::{ed, run};

fn block(e: &harness::Ed) -> Vec<String> {
    e.vim
        .visual_block(&e.text)
        .unwrap()
        .into_iter()
        .map(|r| e.text.slice(r).to_string())
        .collect()
}

#[test]
fn ctrl_v_selects_a_block() {
    let mut e = ed("a|bcd\nefgh\nij\nklmn");
    e.keys("<C-v>");
    assert_eq!(e.mode(), Mode::VisualBlock);
    assert_eq!(e.vim.status(), "-- VISUAL BLOCK --");
    e.keys("ljjj");
    assert_eq!(block(&e), ["bc", "fg", "j", "lm"]);
    e.keys("O");
    assert_eq!(block(&e), ["bc", "fg", "j", "lm"]);
    e.keys("h");
    assert_eq!(block(&e), ["abc", "efg", "ij", "klm"]);
    e.keys("$");
    assert_eq!(
        block(&e),
        ["cd", "gh", "", "mn"],
        "from the anchor's column"
    );
    e.keys("<Esc>");
    assert_eq!(e.mode(), Mode::Normal);
}

#[test]
fn v_and_ctrl_v_switch_modes() {
    let mut e = ed("a|bc\ndef");
    e.keys("v<C-v>");
    assert_eq!(e.mode(), Mode::VisualBlock);
    e.keys("V");
    assert_eq!(e.mode(), Mode::VisualLine);
    e.keys("<C-v><C-v>");
    assert_eq!(e.mode(), Mode::Normal);
}

#[test]
fn block_delete_yank_and_put() {
    assert_eq!(run("a|bcd\nefgh\nijkl", "<C-v>jld"), "a|d\neh\nijkl");
    assert_eq!(
        run("a|bcd\nefgh\nij", "<C-v>jjlx"),
        "a|cd\negh\ni",
        "l stops on ij"
    );
    let mut e = ed("a|bcd\nefgh\nijkl");
    e.keys("<C-v>jly");
    assert_eq!(e.show(), "a|bcd\nefgh\nijkl");
    e.keys("$p");
    assert_eq!(e.show(), "abcd|bc\nefghfg\nijkl");
    e.keys("u");
    e.keys("gg0P");
    assert_eq!(e.show(), "|bcabcd\nfgefgh\nijkl");
}

#[test]
fn block_put_pads_short_lines_and_adds_lines() {
    let mut e = ed("|ab\ncd");
    e.keys("<C-v>jly");
    e.keys("j$p");
    assert_eq!(e.show(), "ab\ncd|ab\n  cd");
}

#[test]
fn dollar_block_deletes_to_each_line_end() {
    assert_eq!(run("a|bcd\nefgh\nij", "<C-v>jj$d"), "|a\ne\ni");
    assert_eq!(run("a|bcd\nefgh", "<C-v>jD"), "|a\ne");
}

#[test]
fn block_insert_types_on_every_line() {
    assert_eq!(
        run("a|bcd\nefgh\nijkl", "<C-v>jjI--<Esc>"),
        "a|--bcd\ne--fgh\ni--jkl"
    );
    assert_eq!(run("a|bcd\ne\nijkl", "<C-v>jjI-<Esc>"), "a|-bcd\ne\ni-jkl");
}

#[test]
fn block_append_pads_short_lines() {
    assert_eq!(
        run("a|bcd\ne\nijkl", "<C-v>jjA-<Esc>"),
        "ab|-cd\ne -\nij-kl"
    );
    assert_eq!(
        run("a|bcd\ne\nijkl", "<C-v>jj$A;<Esc>"),
        "abcd|;\ne;\nijkl;"
    );
}

#[test]
fn block_change_replaces_every_line() {
    let mut e = ed("a|bcd\nefgh\nijkl");
    e.keys("<C-v>jjlcX<Esc>");
    assert_eq!(e.show(), "a|Xd\neXh\niXl");
    // The editor has no way to group undo steps: the copies on the other lines come off
    // first, then the typing, then the delete.
    e.keys("u");
    assert_eq!(e.text.to_string(), "aXd\neh\nil");
    e.keys("u");
    assert_eq!(e.text.to_string(), "ad\neh\nil");
    e.keys("u");
    assert_eq!(e.text.to_string(), "abcd\nefgh\nijkl");
}

#[test]
fn block_change_repeats_with_dot() {
    let mut e = ed("a|bcdef\nghijkl");
    e.keys("<C-v>jlcX<Esc>");
    assert_eq!(e.show(), "a|Xdef\ngXjkl");
    e.keys("l.");
    assert_eq!(e.show(), "aX|Xf\ngXXl");
}

#[test]
fn block_replace_and_case() {
    assert_eq!(run("a|bcd\nefgh", "<C-v>jlrx"), "a|xxd\nexxh");
    assert_eq!(run("a|bcd\nefgh", "<C-v>jlU"), "a|BCd\neFGh");
    assert_eq!(run("a|bcd\nefgh", "<C-v>jl~"), "a|BCd\neFGh");
}

#[test]
fn block_delete_repeats_with_dot() {
    assert_eq!(run("a|bcdef\nghijkl", "<C-v>jld."), "a|f\ngl");
}

#[test]
fn block_shift_shifts_whole_lines() {
    assert_eq!(run("a|b\ncd", "<C-v>j>"), "  |ab\n  cd");
}

#[test]
fn gv_reselects_the_block() {
    let mut e = ed("a|bcd\nefgh");
    e.keys("<C-v>jl<Esc>gv");
    assert_eq!(e.mode(), Mode::VisualBlock);
    assert_eq!(block(&e), ["bc", "fg"]);
}
