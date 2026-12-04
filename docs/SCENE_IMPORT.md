# Scene & Profile Import

## Goal

Allow users to import existing OBS Studio scene collections and profiles so they can migrate without rebuilding everything from scratch.

## What We Import

- Scene collections (`.json` files in the OBS config directory)
- Profiles (settings for output, video, audio, etc.)
- Source definitions, filters, and transform data where possible
- Hotkeys (best-effort)

## Approach

1. Locate OBS config directory (platform-specific)
2. Parse scene collection JSON
3. Map known source types to OBS Next equivalents
4. Present a preview of what will be imported and any unsupported items
5. Create the corresponding scenes/sources in the new application

## Compatibility Notes

- Not every third-party source or filter will have a direct equivalent on day one
- Unsupported items are reported clearly so users know what needs manual attention
- Profiles can be imported partially (video settings, output settings, etc.)

## Priority

High. Migration path is essential for adoption of a new tool in this space.
