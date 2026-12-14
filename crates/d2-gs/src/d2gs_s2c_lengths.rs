// Fixed vector of total 1.14d server-to-client frame widths (opcode included), generated once from the pinned
// sources below. Do not edit.
// MephisTools/diablo2-protocol 173e55723b90a37aa8baabe913cd8e4dfb3fb9b4: data/1.14/d2gs.json toClient.
// jaenster/libd2 1a70dce808bd83975f574dc5b70e0c00f2b3c7df: SC_SIZE (1.14d realm table).
// Where the two disagree, the 14 rows of spec/d2gs/s2c_1_14d_overrides.json take the libd2 realm total.
// SHA-256 protodef-1.14-source.json: d012bea7a7fc1c95fdeaefdc66cd641c8d5639188e958fc52685946d48225a4b
// SHA-256 libd2-realm-sc-source.zig: 47e2d29dc0a4dd1da657703a320ffbdd915ebc84ccb38af9680ba7e40718b128
// Override manifest SHA-256 (canonical JSON: sorted keys, compact):
// f93d2a9274d5735be7fa705e5c6d9d2e95e7515fc666da589f013ba4a332dc85.
// Source notices: spec/d2gs/s2c_lengths_sources.md.

/// Bootstrap GameFlags total width, including the opcode.
pub(super) const GAME_FLAGS_LEN: usize = 8;

/// Total width, including the opcode, for fixed Classic 1.14d world frames.
pub(super) fn fixed_len(opcode: u8) -> Option<usize> {
    match opcode {
        0x00 => Some(1), // D2GS_GAMELOADING
        0x02 => Some(1), // D2GS_LOADSUCCESSFUL
        0x03 => Some(12), // D2GS_LOADACT
        0x04 => Some(1), // D2GS_LOADCOMPLETE
        0x05 => Some(1), // D2GS_UNLOADCOMPLETE
        0x06 => Some(1), // D2GS_GAMEEXITSUCCESSFUL
        0x07 => Some(6), // D2GS_MAPREVEAL
        0x08 => Some(6), // D2GS_MAPHIDE
        0x09 => Some(11), // 1.14d override: D2GS_ASSIGNLVLWARP (ProtoDef 12)
        0x0A => Some(6), // D2GS_REMOVEOBJECT
        0x0B => Some(6), // D2GS_GAMEHANDSHAKE
        0x0C => Some(9), // D2GS_NPCHIT
        0x0D => Some(13), // D2GS_PLAYERSTOP
        0x0E => Some(12), // 1.14d override: D2GS_OBJECTSTATE (ProtoDef 11)
        0x0F => Some(16), // D2GS_PLAYERMOVE
        0x10 => Some(16), // D2GS_CHARTOOBJ
        0x11 => Some(8), // D2GS_REPORTKILL
        0x12 => Some(26), // D2GS_UNKNOWN1
        0x13 => Some(14), // D2GS_UNKNOWN2
        0x14 => Some(18), // D2GS_UNKNOWN3
        0x15 => Some(11), // D2GS_REASSIGNPLAYER
        0x18 => Some(15), // D2GS_UNKNOWN5
        0x19 => Some(2), // D2GS_SMALLGOLDPICKUP
        0x1A => Some(2), // D2GS_BADDEXP
        0x1B => Some(3), // D2GS_WADDEXP
        0x1C => Some(5), // D2GS_DWADDEXP
        0x1D => Some(3), // D2GS_SETBYTEATTR
        0x1E => Some(4), // D2GS_SETWORDATTR
        0x1F => Some(6), // D2GS_SETDWORDATTR
        0x20 => Some(10), // D2GS_ATTRIBUTEUPDATE
        0x21 => Some(12), // D2GS_UPDATEITEMOSKILL
        0x22 => Some(12), // D2GS_UPDATEITEMSKILL
        0x23 => Some(13), // D2GS_SETSKILL
        0x24 => Some(90), // D2GS_UNKNOWN6
        0x25 => Some(90), // D2GS_UNKNOWN7
        0x27 => Some(40), // D2GS_NPCINFO
        0x28 => Some(103), // D2GS_QUESTINFO
        0x29 => Some(97), // D2GS_GAMEQUESTINFO
        0x2A => Some(15), // D2GS_NPCTRANSACTION
        0x2C => Some(8), // D2GS_PLAYSOUND
        0x3F => Some(8), // D2GS_USESTACKABLEITEM
        0x40 => Some(13), // D2GS_UNKNOWN8
        0x42 => Some(6), // D2GS_CLEARCURSOR
        0x45 => Some(13), // D2GS_UNKNOWN9
        0x47 => Some(11), // D2GS_RELATOR1
        0x48 => Some(11), // D2GS_RELATOR2
        0x4C => Some(16), // D2GS_UNITSKILLONTARGET
        0x4D => Some(17), // 1.14d override: D2GS_UNITCASTSKILL (ProtoDef 15)
        0x4E => Some(7), // D2GS_MERCFORHIRE
        0x4F => Some(1), // D2GS_STARTMERCLIST
        0x50 => Some(15), // 1.14d override: D2GS_STARTGAME (ProtoDef 1)
        0x51 => Some(14), // D2GS_WORLDOBJECT
        0x52 => Some(42), // D2GS_QUESTLOGINFO
        0x53 => Some(10), // D2GS_PLAYERSLOTREFRESH
        0x54 => Some(3), // 1.14d override: D2GS_UNKNOWN10 (ProtoDef 10)
        0x57 => Some(14), // 1.14d override: D2GS_UNUSED28 (ProtoDef 1)
        0x58 => Some(7), // 1.14d override: D2GS_UNKNOWN12 (ProtoDef 14)
        0x59 => Some(26), // D2GS_CREATECLIENTPLAYER
        0x5A => Some(40), // D2GS_EVENTMESSAGES
        0x5C => Some(5), // D2GS_PLAYERLEFT
        0x5D => Some(6), // 1.14d override: D2GS_QUESTITEMSTATE (ProtoDef 4)
        0x5E => Some(38), // D2GS_UNKNOWN13
        0x5F => Some(5), // D2GS_UNKNOWN14
        0x60 => Some(7), // D2GS_TOWNPORTALSTATE
        0x61 => Some(2), // D2GS_UNKNOWN15
        0x62 => Some(7), // D2GS_UNKNOWN16
        0x63 => Some(21), // 1.14d override: D2GS_WAYPOINTMENU (ProtoDef 13)
        0x65 => Some(7), // D2GS_PLAYERKILLCOUNT
        0x66 => Some(7), // D2GS_UNKNOWN17
        0x67 => Some(16), // D2GS_NPCMOVE
        0x68 => Some(21), // D2GS_NPCMOVETOTARGET
        0x69 => Some(12), // D2GS_NPCSTATE
        0x6A => Some(12), // 1.14d override: D2GS_UNKNOWN18 (ProtoDef 7)
        0x6B => Some(16), // D2GS_NPCACTION
        0x6C => Some(16), // D2GS_NPCATTACK
        0x6D => Some(10), // D2GS_NPCSTOP
        0x6E => Some(1), // D2GS_UNKNOWN19
        0x6F => Some(1), // D2GS_UNKNOWN20
        0x70 => Some(1), // D2GS_UNKNOWN21
        0x71 => Some(1), // D2GS_UNKNOWN22
        0x72 => Some(1), // D2GS_UNKNOWN23
        0x73 => Some(32), // D2GS_UNKNOWN24
        0x74 => Some(10), // D2GS_PLAYERCORPSEASSIGN
        0x75 => Some(13), // D2GS_PLAYERPARTYINFO
        0x76 => Some(6), // D2GS_PLAYERINPROXIMITY
        0x77 => Some(2), // D2GS_TRADEACTION
        0x78 => Some(21), // D2GS_TRADEACCEPTED
        0x79 => Some(6), // D2GS_GOLDINTRADE
        0x7A => Some(13), // 1.14d override: D2GS_LOGONRESPONSE (ProtoDef 3)
        0x7B => Some(8), // D2GS_ASSIGNSKILLHOTKEY
        0x7C => Some(6), // D2GS_USESCROLL
        0x7D => Some(18), // D2GS_SETITEMSTATE
        0x7E => Some(5), // D2GS_UNKNOWN25
        0x7F => Some(10), // 1.14d override: D2GS_ALLYPARTYINFO (ProtoDef 12)
        0x81 => Some(20), // D2GS_ASSIGNMERC
        0x82 => Some(29), // D2GS_PORTALOWNERSHIP
        0x89 => Some(2), // D2GS_UNIQUEEVENTS
        0x8A => Some(6), // D2GS_NPCWANTSTOINTERACT
        0x8B => Some(6), // D2GS_PLAYERRELATIONSHIP
        0x8C => Some(11), // D2GS_RELATIONSHIPUPDATE
        0x8D => Some(7), // D2GS_ASSIGNPLAYERTOPARTY
        0x8E => Some(10), // D2GS_CORPSEASSIGN
        0x8F => Some(33), // D2GS_PONG
        0x90 => Some(13), // D2GS_PARTYAUTOMAPINFO
        0x91 => Some(26), // D2GS_UNKNOWN26
        0x92 => Some(6), // D2GS_UNKNOWN27
        0x93 => Some(8), // D2GS_UNKNOWN28
        0x95 => Some(13), // D2GS_LIFEANDMANAUPDATE
        0x96 => Some(9), // D2GS_WALKVERIFY
        0x97 => Some(1), // D2GS_WEAPONSWITCH
        0x98 => Some(7), // D2GS_UNKNOWN29
        0x99 => Some(16), // D2GS_SKILLTRIGGERED
        0x9A => Some(17), // D2GS_UNKNOWN30
        0x9B => Some(7), // D2GS_MERCRELATED
        0x9E => Some(7), // D2GS_BMERCATTRIBUTE
        0x9F => Some(8), // D2GS_WMERCATTRIBUTE
        0xA0 => Some(10), // D2GS_DWMERCATTRIBUTE
        0xA1 => Some(7), // D2GS_BMERCADDEXP
        0xA2 => Some(8), // D2GS_WMERCADDEXP
        0xA3 => Some(24), // D2GS_UNKNOWN31
        0xA4 => Some(3), // D2GS_UNKNOWN32
        0xA5 => Some(8), // D2GS_UNKNOWN33
        0xA7 => Some(7), // D2GS_DELAYEDSTATE
        0xA9 => Some(7), // D2GS_ENDSTATE
        0xAB => Some(7), // D2GS_NPCHEAL
        0xB0 => Some(1), // D2GS_GAMECONNECTIONTERMINATED
        0xB2 => Some(53), // 1.14d override: D2GS_UNKNOWN37 (ProtoDef 1)
        0xB4 => Some(5), // 1.14d override: D2GS_UNKNOWN38 (ProtoDef 1)
        _ => None,
    }
}
