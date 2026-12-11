# thaum-renderer/domain/persistence

## purpose
Own renderer-neutral durable state shapes that applications serialize into their own user-session storage without making those storage paths part of renderer domain behavior.

## owns
- renderer persistence sub-boundaries and their cross-application state contracts

## does not own
- application-specific file paths, atomic file writes, or user identity
- painter document, multiplayer, or shared-session persistence
- live camera, module registry, palette, or preset interaction behavior

## children-encapsulations
- `ui-session-state/`
  - default

## contents
- `contract.md`
  - boundary truth

## dependencies
- none

## exposed interfaces
- renderer persistence types are declared by child encapsulations

## interface consumers
- `thaum-painter/domain/user-state/`: renderer UI-session state

## artifacts
- none

## tests
- child persistence-boundary tests

## data
- none

## notes
- Consumers own the actual disk path and file I/O so the renderer remains reusable across applications.
