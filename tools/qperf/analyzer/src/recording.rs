//! Strict, bounded-memory reading for the current recording format.

use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

use anyhow::Context;

use super::{DecodedRecord, MAX_QPERF_RECORD_BYTES, SampleRecord};

pub(super) struct V3Records {
    input: BufReader<File>,
    records: u64,
    finished: bool,
}

impl V3Records {
    pub(super) fn open(path: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            input: BufReader::new(File::open(path).context("failed to open v3 recording")?),
            records: 0,
            finished: false,
        })
    }

    fn read_record(&mut self) -> anyhow::Result<Option<DecodedRecord>> {
        if self.input.fill_buf()?.is_empty() {
            return Ok(None);
        }
        let sample: SampleRecord = bincode::decode_from_std_read(
            &mut self.input,
            bincode::config::standard().with_limit::<MAX_QPERF_RECORD_BYTES>(),
        )
        .with_context(|| {
            format!(
                "invalid or truncated v3 record after {} records",
                self.records
            )
        })?;
        if sample.trace.is_empty()
            || sample.trace[0] != sample.pc
            || sample.pc == 0
            || sample.callchain > 1
        {
            anyhow::bail!("invalid v3 record fields after {} records", self.records);
        }
        self.records += 1;
        Ok(Some(DecodedRecord {
            elapsed_ns: Some(sample.elapsed_ns),
            pc: Some(sample.pc),
            sp: (sample.sp != 0).then_some(sample.sp),
            fp: (sample.fp != 0).then_some(sample.fp),
            cpu: Some(sample.cpu),
            callchain: Some(sample.callchain),
            trace: sample.trace,
        }))
    }
}

impl Iterator for V3Records {
    type Item = anyhow::Result<DecodedRecord>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        match self.read_record() {
            Ok(Some(record)) => Some(Ok(record)),
            result => {
                self.finished = true;
                result.err().map(Err)
            }
        }
    }
}
