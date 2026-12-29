// Structured screenshot plan for scripts/screenshots-recording.js. Entries only name allowlisted
// renderer actions/waits; seed data travels as JSON data over the dev IPC bridge, never as
// generated JavaScript source.
'use strict';

const PAGE_DEFS = Object.freeze([
  {
    name: '01-highlights-loaded',
    alias: 'highlights-loaded',
    action: 'highlightsLoaded',
    waitFor: 'highlightsLoaded',
    timeout: 135000,
    wait: 800
  },
  {
    name: '02-highlights-queue',
    alias: 'highlights-queue',
    action: 'seedQueue',
    waitFor: 'queueSeeded',
    timeout: 135000,
    wait: 1000
  },
  {
    name: '03-director-queue',
    alias: 'director-queue',
    action: 'seedQueueDirector',
    waitFor: 'directorQueueReady',
    timeout: 135000,
    wait: 1200
  },
  {
    name: '04-director-presets',
    alias: 'director-presets',
    action: 'seedQueueDirectorLibrary',
    waitFor: 'directorPresetsReady',
    timeout: 135000,
    wait: 1000
  },
  {
    name: '05-director-editor',
    alias: 'director-editor',
    action: 'seedCustomPreset',
    waitFor: 'directorEditorReady',
    timeout: 135000,
    wait: 1200
  },
  {
    name: '06-record-confirm',
    alias: 'record-confirm',
    action: 'recordConfirm',
    waitFor: 'recordConfirmReady',
    timeout: 135000,
    wait: 1000
  },
  {
    name: '07-record-progress',
    alias: 'record-progress',
    action: 'recordProgress',
    waitFor: 'recordProgressReady',
    timeout: 135000,
    wait: 1000
  },
  {
    name: '08-settings-recording',
    alias: 'settings-recording',
    action: 'settingsRecording',
    waitFor: 'settingsRecordingReady',
    timeout: 30000,
    wait: 1200
  },
  {
    name: '09-settings-output',
    alias: 'settings-output',
    action: 'settingsOutput',
    waitFor: 'settingsOutputReady',
    timeout: 30000,
    wait: 1000
  },
  {
    name: '10-settings-update-progress',
    alias: 'settings-update-progress',
    action: 'settingsUpdateProgress',
    waitFor: 'settingsUpdateProgressReady',
    timeout: 30000,
    wait: 1000
  }
]);

const ACTIONS = Object.freeze([...new Set(PAGE_DEFS.map(def => def.action))]);
const WAITS = Object.freeze([...new Set(PAGE_DEFS.map(def => def.waitFor))]);
const ACTION_SET = new Set(ACTIONS);
const WAIT_SET = new Set(WAITS);

function selectPages(requestedNames) {
  if (!requestedNames) return [...PAGE_DEFS];
  const selected = [];
  for (const name of requestedNames) {
    const def = PAGE_DEFS.find(item => item.name === name || item.alias === name);
    if (def && !selected.includes(def)) selected.push(def);
  }
  return selected;
}

function buildRecordingShotPlan({ selected = PAGE_DEFS, seed, out }) {
  const shots = [...selected].map(def => {
    if (!ACTION_SET.has(def.action)) throw new Error(`Unknown screenshot action: ${def.action}`);
    if (!WAIT_SET.has(def.waitFor)) throw new Error(`Unknown screenshot wait: ${def.waitFor}`);
    return {
      name: def.name,
      action: def.action,
      waitFor: def.waitFor,
      timeout: def.timeout,
      wait: def.wait
    };
  });
  return { out, seed, shots };
}

module.exports = { PAGE_DEFS, ACTIONS, WAITS, selectPages, buildRecordingShotPlan };
