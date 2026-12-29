// Pure update-guard policy for runtime dependencies. Only assets that are actually used by the
// HLAE/recording pipeline (manifest featureGates under "recording") are blocked while CS2 or a
// recording is active; OBS, OCR models, geometry and other components update independently.
const RECORDING_WAIT_REASON = 'Wait until the recording is finished.';
const CS2_CLOSE_REASON = 'Close CS2 before updating recording assets.';

function requiresCs2AssetGuard(effective) {
  if (effective?.delivery !== 'download' || effective?.executor !== 'builtin-download') return false;
  const gates = Array.isArray(effective?.featureGates) ? effective.featureGates : [];
  return gates.some(gate => typeof gate === 'string' && (gate === 'recording' || gate.startsWith('recording.')));
}

function blockedReasonForAsset(effective, { recordingActive = false, cs2Running = false } = {}) {
  if (!requiresCs2AssetGuard(effective)) return '';
  if (recordingActive) return RECORDING_WAIT_REASON;
  if (cs2Running) return CS2_CLOSE_REASON;
  return '';
}

module.exports = {
  RECORDING_WAIT_REASON,
  CS2_CLOSE_REASON,
  requiresCs2AssetGuard,
  blockedReasonForAsset
};
