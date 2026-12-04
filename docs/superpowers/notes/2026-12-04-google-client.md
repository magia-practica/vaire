# Google OAuth client: what Google's rules say (checked 2026-12-04)

Scopes Vairë requests (`src/auth/google.rs`): `drive.readonly` (restricted) and `calendar.readonly` (sensitive).

## 7-day refresh-token expiry

Source: https://developers.google.com/identity/protocols/oauth2#expiration

> "A Google Cloud Platform project with an OAuth consent screen configured for an external user type and a publishing status of "Testing" is issued a refresh token expiring in 7 days"

The only exception is when the scopes requested are a subset of name, email address and profile (`openid`, `userinfo.email`, `userinfo.profile`). Drive and Calendar are not in that subset, so the 7-day expiry applies to an External app left in Testing.

## Publishing an unverified app (consent-screen help, https://support.google.com/cloud/answer/15549945)

- "Publish app" on the Audience page moves an External app to production; production apps are open to any Google Account.
- With sensitive or restricted scopes and no verification, users see the "unverified app" screen (Advanced, then Go to app).
- Unverified apps have a lifetime cap of 100 new users after the unverified screen first shows; it cannot be reset.
- Verification is expected for production apps that meet the verification criteria (sensitive/restricted scopes), meant for apps used by the public.

## Conclusion for Vairë

One personal user: publishing is viable and needed to avoid the weekly re-sign-in. One user is far under the 100-user cap, so verification is not required in practice; the person clicks through the unverified screen once. The guide says so. Not verified here: that Google never revokes refresh tokens of unverified production apps over time (the page lists only the reasons quoted above).
