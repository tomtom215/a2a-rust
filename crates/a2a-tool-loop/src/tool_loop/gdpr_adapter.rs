// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Bridges [`StepJournal`] implementations into `a2a-audit`'s
//! [`CallerStepJournal`](a2a_audit::CallerStepJournal) trait for GDPR Art. 15 /
//! 17 / 20 erasure and export.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_audit::{CallerStepJournal, ExportedStepRun};
use a2a_protocol_types::cipher::AeadCipher;
use a2a_protocol_types::error::{A2aError, A2aResult};

#[cfg(feature = "postgres")]
use super::journal::PostgresStepJournal;
#[cfg(feature = "sqlite")]
use super::journal::SqliteStepJournal;
use super::journal::{InMemoryStepJournal, StepJournal};
use super::journal_codec;

/// Adapts any type-erased `Arc<dyn StepJournal>` into a [`CallerStepJournal`]
/// for [`CallerDataController::with_step_journal`](a2a_audit::CallerDataController::with_step_journal).
///
/// Concrete journals ([`InMemoryStepJournal`], `SqliteStepJournal`,
/// `PostgresStepJournal`) implement [`CallerStepJournal`] directly and can be
/// passed to `with_step_journal` without wrapping.
#[derive(Clone)]
pub struct GdprStepJournal(pub Arc<dyn StepJournal>);

impl std::fmt::Debug for GdprStepJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("GdprStepJournal").finish_non_exhaustive()
    }
}

async fn erase_journal_caller<J: StepJournal + ?Sized>(
    journal: &J,
    caller: &str,
) -> A2aResult<u64> {
    journal
        .erase_caller(caller)
        .await
        .map_err(|e| A2aError::internal(format!("step journal erase_caller: {e}")))
}

async fn export_journal_caller<J: StepJournal + ?Sized>(
    journal: &J,
    caller: &str,
    cipher: Option<&Arc<dyn AeadCipher>>,
) -> A2aResult<Vec<ExportedStepRun>> {
    #[cfg(not(feature = "encryption"))]
    let _ = cipher;
    let raw_entries = journal
        .entries_of(caller, None)
        .await
        .map_err(|e| A2aError::internal(format!("step journal export_caller: {e}")))?;
    let mut exported = Vec::with_capacity(raw_entries.len());
    for (key, entry) in raw_entries {
        let summary = entry.summary(&key);
        let checkpoint = journal_codec::decode_checkpoint_body(
            &key,
            entry.revision,
            &entry.body,
            #[cfg(feature = "encryption")]
            cipher,
        )
        .await
        .map_err(|e| {
            A2aError::internal(format!(
                "step journal checkpoint decode for run {key:?}: {e}"
            ))
        })?;
        let summary_val = serde_json::to_value(&summary).map_err(|e| {
            A2aError::internal(format!(
                "step journal summary serialize for run {key:?}: {e}"
            ))
        })?;
        let checkpoint_val = serde_json::to_value(&checkpoint).map_err(|e| {
            A2aError::internal(format!(
                "step journal checkpoint serialize for run {key:?}: {e}"
            ))
        })?;
        exported.push(ExportedStepRun::new(summary_val, checkpoint_val));
    }
    Ok(exported)
}

impl CallerStepJournal for GdprStepJournal {
    fn erase_caller<'a>(
        &'a self,
        caller: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(erase_journal_caller(&*self.0, caller))
    }

    fn export_caller<'a>(
        &'a self,
        caller: &'a str,
        cipher: Option<&'a Arc<dyn AeadCipher>>,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<ExportedStepRun>>> + Send + 'a>> {
        Box::pin(export_journal_caller(&*self.0, caller, cipher))
    }
}

impl CallerStepJournal for InMemoryStepJournal {
    fn erase_caller<'a>(
        &'a self,
        caller: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(erase_journal_caller(self, caller))
    }

    fn export_caller<'a>(
        &'a self,
        caller: &'a str,
        cipher: Option<&'a Arc<dyn AeadCipher>>,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<ExportedStepRun>>> + Send + 'a>> {
        Box::pin(export_journal_caller(self, caller, cipher))
    }
}

#[cfg(feature = "sqlite")]
impl CallerStepJournal for SqliteStepJournal {
    fn erase_caller<'a>(
        &'a self,
        caller: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(erase_journal_caller(self, caller))
    }

    fn export_caller<'a>(
        &'a self,
        caller: &'a str,
        cipher: Option<&'a Arc<dyn AeadCipher>>,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<ExportedStepRun>>> + Send + 'a>> {
        Box::pin(export_journal_caller(self, caller, cipher))
    }
}

#[cfg(feature = "postgres")]
impl CallerStepJournal for PostgresStepJournal {
    fn erase_caller<'a>(
        &'a self,
        caller: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<u64>> + Send + 'a>> {
        Box::pin(erase_journal_caller(self, caller))
    }

    fn export_caller<'a>(
        &'a self,
        caller: &'a str,
        cipher: Option<&'a Arc<dyn AeadCipher>>,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<ExportedStepRun>>> + Send + 'a>> {
        Box::pin(export_journal_caller(self, caller, cipher))
    }
}
