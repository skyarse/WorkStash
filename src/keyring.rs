use crate::{i18n::msg, library::Library};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension, Transaction};

pub fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS keyring_slots(
            token TEXT PRIMARY KEY, slot TEXT NOT NULL, inherited INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

impl Library {
    // The logical tokens also authenticate vault ciphertext, so they must survive a restore.
    pub fn inherit_keyring(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute_batch(
            "DELETE FROM pending_secret_deletions;
             INSERT OR IGNORE INTO keyring_slots
               SELECT token,token,1 FROM entries WHERE kind='credential'
               UNION SELECT token,token,1 FROM credential_secrets
               UNION SELECT credential_token,credential_token,1 FROM n8n_profiles
                     WHERE credential_token IS NOT NULL;
             UPDATE keyring_slots SET inherited=1;",
        )?;
        Ok(tx.commit()?)
    }

    pub fn keyring_slot(&self, token: &str) -> Result<(String, bool)> {
        self.db
            .query_row(
                "SELECT COALESCE(s.slot, reference.token), COALESCE(s.inherited, 0)
             FROM (
                SELECT token FROM entries WHERE kind='credential' AND token=?1
                UNION ALL SELECT token FROM credential_secrets WHERE token=?1
                UNION ALL SELECT credential_token FROM n8n_profiles WHERE credential_token=?1
             ) reference LEFT JOIN keyring_slots s ON s.token=reference.token",
                [token],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .context(msg("error.entry"))
    }

    pub fn write_secret(&self, token: &str, store: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        let (slot, inherited) = self.keyring_slot(token)?;
        if !inherited {
            return store(&slot);
        }
        let local = format!("{:032x}", rand::random::<u128>());
        store(&local)?;
        // A cancelled keyring prompt must leave the inherited link usable.
        let result = self.db.execute(
            "UPDATE keyring_slots SET slot=?, inherited=0 WHERE token=? AND inherited=1 AND slot=?",
            params![local, token, slot],
        );
        if !matches!(result, Ok(1)) {
            crate::desktop::delete_secrets_blocking(&[local])?;
            result?;
            anyhow::bail!(msg("error.entry"));
        }
        Ok(())
    }
}

pub fn detach(tx: &Transaction<'_>, token: &str) -> Result<Option<String>> {
    let (slot, inherited) = tx
        .query_row(
            "DELETE FROM keyring_slots WHERE token=? RETURNING slot,inherited",
            [token],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?
        .unwrap_or_else(|| (token.to_owned(), false));
    if inherited {
        return Ok(None);
    }
    tx.execute(
        "INSERT OR IGNORE INTO pending_secret_deletions VALUES(?)",
        [&slot],
    )?;
    Ok(Some(slot))
}
