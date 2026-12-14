//! Explicit private realm operations. Ordinary roster and create calls never probe for support.

use super::{Duration, Instant, McpSession, McpState, NewGame, RealmError, RealmResult, mc, ms};

const ELIGIBILITY: &str = "terror eligibility";
const CREATE: &str = "game creation";

#[derive(Clone, Copy)]
pub(super) enum Pending {
    Eligibility { nonce: u32 },
    Create { nonce: u32, request_id: u16 },
}

impl Pending {
    pub(super) fn creating(self) -> bool {
        matches!(self, Self::Create { .. })
    }

    fn nonce(self) -> u32 {
        match self {
            Self::Eligibility { nonce } | Self::Create { nonce, .. } => nonce,
        }
    }
}

impl McpSession {
    pub(super) fn terror_ready(&self, step: &'static str) -> RealmResult<()> {
        if self.terror_pending.is_some() {
            return Err(RealmError::State { step, state: "private realm request pending" });
        }
        Ok(())
    }

    fn begin_terror(&mut self, pending: Pending, request: mc::TerrorZones) -> RealmResult<u32> {
        let message = mc::McpClient::TerrorZones(request);
        let body = message.encode_body()?;
        self.unsolicited.retain(|m| m.id() != mc::TERROR_ZONES_ID);
        self.terror_nonce = pending.nonce();
        // An I/O error can follow a partial write. Keep the operation pending
        // until its correlated reply or connection teardown, including on timeout.
        self.terror_pending = Some(pending);
        if let Err(error) = self.link.send(message.id(), &body) {
            if matches!(error, RealmError::Wire(_)) {
                self.terror_pending = None;
            }
            return Err(error);
        }
        Ok(pending.nonce())
    }

    /// Requests eligibility for the authenticated roster after a successful
    /// CHARLIST2. Call only for a known compatible private 3.4 gateway.
    pub fn begin_terror_eligibility(&mut self) -> RealmResult<u32> {
        self.require(ELIGIBILITY, &[McpState::Started, McpState::CharacterChosen])?;
        self.terror_ready(ELIGIBILITY)?;
        if self.character_acts_nonce.is_none() {
            return Err(RealmError::State { step: ELIGIBILITY, state: "before MCP_CHARLIST2" });
        }
        let nonce = self.terror_nonce.wrapping_add(1);
        self.begin_terror(Pending::Eligibility { nonce }, mc::TerrorZones::Eligibility { nonce })
    }

    /// Returns only the requested roster. A timeout leaves the nonce live for another poll.
    pub fn poll_terror_eligibility(
        &mut self,
        nonce: u32,
        wait: Duration,
    ) -> RealmResult<Option<Vec<ms::TerrorCharacter>>> {
        let Some(reply) = self.poll_terror(ELIGIBILITY, nonce, false, wait)? else { return Ok(None) };
        let ms::TerrorZones::Eligibility { result, characters, .. } = reply else { unreachable!() };
        Self::check(ELIGIBILITY, result)?;
        Ok(Some(characters))
    }

    /// Sends one atomic create including the founder choice to a known compatible
    /// private 3.4 gateway. The gateway authorizes the choice at creation.
    pub fn begin_create_game_with_terror_zones(&mut self, game: &NewGame, enabled: bool) -> RealmResult<u32> {
        self.require(CREATE, &[McpState::CharacterChosen])?;
        self.terror_ready(CREATE)?;
        let nonce = self.terror_nonce.wrapping_add(1);
        let request_id = self.request_id();
        self.queue_position = None;
        self.begin_terror(
            Pending::Create { nonce, request_id },
            mc::TerrorZones::Create { nonce, enabled, game: game.create_request(request_id) },
        )
    }

    /// Poll the original nonce again on timeout. Never resend or fall back to
    /// regular creation when the outcome is unknown.
    pub fn poll_create_game_with_terror_zones(
        &mut self,
        nonce: u32,
        wait: Duration,
    ) -> RealmResult<Option<ms::CreateGame>> {
        let Some(reply) = self.poll_terror(CREATE, nonce, true, wait)? else { return Ok(None) };
        let ms::TerrorZones::Create { game, .. } = reply else { unreachable!() };
        Self::check(CREATE, game.result)?;
        Ok(Some(game))
    }

    fn poll_terror(
        &mut self,
        step: &'static str,
        nonce: u32,
        creating: bool,
        wait: Duration,
    ) -> RealmResult<Option<ms::TerrorZones>> {
        let Some(pending) = self.terror_pending.filter(|p| p.nonce() == nonce && p.creating() == creating) else {
            return Err(RealmError::State { step, state: "no matching private realm request" });
        };
        let deadline = Instant::now() + wait;
        loop {
            let reply = match self.wait_for_until(step, mc::TERROR_ZONES_ID, deadline) {
                Ok(ms::McpServer::TerrorZones(reply)) => reply,
                Ok(_) => unreachable!("wait_for_until returns the requested id"),
                Err(RealmError::Timeout { .. }) => return Ok(None),
                Err(error) => return Err(error),
            };
            let received = match &reply {
                ms::TerrorZones::Eligibility { nonce, .. } | ms::TerrorZones::Create { nonce, .. } => *nonce,
            };
            if received != nonce {
                // A late duplicate for an earlier operation cannot resolve this one.
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                continue;
            }
            match (pending, &reply) {
                (Pending::Eligibility { .. }, ms::TerrorZones::Eligibility { .. }) => {}
                (Pending::Create { request_id, .. }, ms::TerrorZones::Create { game, .. })
                    if request_id == game.request_id => {}
                _ => return Err(RealmError::Protocol("private realm operation or request id mismatch".into())),
            }
            self.terror_pending = None;
            return Ok(Some(reply));
        }
    }
}
