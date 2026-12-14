use std::io::{self, Write};

pub fn write_realm_logon(
    writer: &mut impl Write,
    token: u32,
    password_hash: &[u8; 20],
    realm: &str,
) -> io::Result<()> {
    let length = string_frame_length(29, &[realm])?;
    writer.write_all(&[0xff, 0x3e])?;
    writer.write_all(&length.to_le_bytes())?;
    writer.write_all(&token.to_le_bytes())?;
    writer.write_all(password_hash)?;
    write_string(writer, realm)
}

pub struct CreateGame<'a> {
    pub request_id: u16,
    pub difficulty: u32,
    pub level_difference: u8,
    pub max_players: u8,
    pub name: &'a str,
    pub password: &'a str,
    pub description: &'a str,
}

impl CreateGame<'_> {
    pub fn write(&self, writer: &mut impl Write) -> io::Result<()> {
        let strings = [self.name, self.password, self.description];
        let length = string_frame_length(15, &strings)?;
        writer.write_all(&length.to_le_bytes())?;
        writer.write_all(&[0x03])?;
        writer.write_all(&self.request_id.to_le_bytes())?;
        writer.write_all(&self.difficulty.to_le_bytes())?;
        writer.write_all(&[1, self.level_difference, self.max_players])?;
        for value in strings {
            write_string(writer, value)?;
        }
        Ok(())
    }
}

fn string_frame_length(fixed: usize, strings: &[&str]) -> io::Result<u16> {
    let mut bytes = fixed;
    for value in strings {
        if !value.is_ascii() || value.as_bytes().contains(&0) || value.len() > u16::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid protocol string",
            ));
        }
        bytes += value.len();
    }
    u16::try_from(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "packet is too long"))
}

fn write_string(writer: &mut impl Write, value: &str) -> io::Result<()> {
    writer.write_all(value.as_bytes())?;
    writer.write_all(&[0])
}
