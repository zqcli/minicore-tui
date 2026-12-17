use minicore_host_protocol::ExtensionId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtensionInput<'a> {
    Backend {
        id: &'a str,
        command: &'a str,
        args: &'a str,
    },
    Panel {
        id: &'a str,
        panel: &'a str,
        arg: &'a str,
    },
    InvalidReserved,
}

impl<'a> ExtensionInput<'a> {
    pub(super) fn parse(name: &'a str, args: &'a str, text: &'a str) -> Option<Self> {
        if name.starts_with('/') {
            return None;
        }
        let (id, command) = name.split_once(':')?;
        if id.parse::<ExtensionId>().is_err() {
            return Some(Self::InvalidReserved);
        }
        Some(
            if let Some(panel) = command.strip_prefix("ui:")
                && crate::config::extensions::valid_panel_id(panel)
            {
                // Consume just the separator; preserve every byte of the one argv item.
                let arg = text
                    .trim_start()
                    .split_once(char::is_whitespace)
                    .map_or("", |(_, rest)| rest);
                Self::Panel { id, panel, arg }
            } else if (1..=64).contains(&command.len())
                && command.as_bytes()[0].is_ascii_alphanumeric()
                && command.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                })
            {
                Self::Backend { id, command, args }
            } else {
                Self::InvalidReserved
            },
        )
    }
}
