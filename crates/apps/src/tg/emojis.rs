//! The emoji the composer's panel offers, by category: single code points
//! only (what `emoji.rs` draws in colour), those two cells wide.

use unicode_width::UnicodeWidthChar;

/// Category icon and its emoji.
const TABS: [(char, &str); 7] = [
    ('😀', "😀😃😄😁😆😅🤣😂🙂🙃😉😊😇🥰😍🤩😘😗😚😙😋😛😜🤪😝🤑🤗🤭🤫🤔🤐🤨😐😑😶😏😒🙄😬🤥😌😔😪🤤😴😷🤒🤕🤢🤮🤧🥵🥶🥴😵🤯🤠🥳😎🤓🧐"),
    ('😢', "😕😟🙁😮😯😲😳🥺😦😧😨😰😥😢😭😱😖😣😞😓😩😫🥱😤😡😠🤬😈👿💀💩🤡👹👺👻👽👾🤖😺😸😹😻😼😽🙀😿😾🙈🙉🙊"),
    ('👍', "👍👎👊✊🤛🤜👏🙌👐🤲🤝🙏✌🤞🤟🤘👌👈👉👆👇✋🤚👋🤙💪🦾🖕✍🤳💅👂👃🧠👀👅👄💋👶🧒👦👧🧑👨👩🧓👴👵"),
    ('❤', "💔💕💞💓💗💖💘💝💟💌🔥✨⭐🌟💫💥💢💦💨🕳🎉🎊🎈🎁🏆🥇🥈🥉💯✅❌❓❗💤🎵🎶"),
    ('🐶', "🐶🐱🐭🐹🐰🦊🐻🐼🐨🐯🦁🐮🐷🐸🐵🐔🐧🐦🐤🦆🦅🦉🦇🐺🐗🐴🦄🐝🐛🦋🐌🐞🐜🦟🦗🕷🦂🐢🐍🦎🐙🦑🦐🦀🐡🐠🐟🐬🐳🐋🦈🌵🌲🌳🌴🌱🌿🍀🍁🍂🍃🌺🌻🌹🌷🌼🌸"),
    ('🍔', "🍏🍎🍐🍊🍋🍌🍉🍇🍓🍈🍒🍑🥭🍍🥥🥝🍅🍆🥑🥦🥒🌶🌽🥕🥔🍠🥐🍞🥖🧀🥚🍳🥞🥓🥩🍗🍖🌭🍔🍟🍕🥪🌮🌯🥗🍝🍜🍲🍛🍣🍱🍤🍙🍚🍘🍥🍦🍩🍪🎂🍰🍫🍬🍭☕🍵🍺🍻🥂🍷🥃🍸🍹"),
    ('⚽', "⚽🏀🏈⚾🎾🏐🏉🎱🏓🏸🥊🥋⛳🎯🎮🎲🎸🎹🎺🎻🥁🎤🎧🎬🎨📷📱💻⌨🖥💡🔋🔑🔒📚📝✏📌📎✂🧲🔧🔨💰💳💎⚙🧪🔭🚗🚕🚌🚑🚒🚀✈🚲⛵🏠🌍🌙☀⛅🌈☔⚡❄"),
];

pub const TAB_COUNT: usize = TABS.len();

/// The icon of category `tab`.
pub fn icon(tab: usize) -> char {
    TABS[tab.min(TAB_COUNT - 1)].0
}

/// The emoji of category `tab`, those that take two cells.
pub fn items(tab: usize) -> Vec<char> {
    TABS[tab.min(TAB_COUNT - 1)].1.chars().filter(|c| c.width() == Some(2)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_category_has_emoji_and_fits_the_panel() {
        for tab in 0..TAB_COUNT {
            let n = items(tab).len();
            assert!((20..=72).contains(&n), "tab {tab} has {n}");
        }
        assert!(items(0).contains(&'😀') && items(2).contains(&'👍'));
    }
}
