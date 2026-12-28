---
title: Each profile's own library
description: Hide games from one person, give a game its own settings or cover for them, pick their Steam account, and set an age limit.
---

Choose which games each person sees. You can hide games for one profile, change how a game streams
for that profile, and set an age limit.

Every [profile](/docs/profiles) starts with the same games: the ones in your own library. You can
leave games out for one profile. A game you hide in your own library is hidden for everyone. The
Apple, Android, Linux and Windows apps show players the library of the profile they play as.

On this page, Alex is you, the owner, and Kid is a profile you added.

## Open a profile's library

In the [web console](/docs/web-console), open **Library** and click its title, **Alex's library ▾**.
The menu lists every profile, once the host has more than one. The console keeps your choice when you
go to another page.

The profile's desktop doesn't have to run for this.

## Hide or change a game for one profile

| To do this | In Kid's library |
|---|---|
| Hide a game | Choose **Hide for Kid**. Kid no longer sees the game and can't start it. **Show for Kid again** brings it back |
| Hide a whole launcher | Turn it off under **Sources** |
| Stream a game differently | Change its **Stream** settings. They are marked **Only for Kid**. **Use Alex's setting** removes them |
| Use another cover | Pick a cover or artwork. **Use Alex's picture** removes it |

You add, edit, install and remove shared games in your own library. The link **Open Alex's library**
takes you there. A launcher that is off in your own library shows as **Turned off in Alex's library**.

Hiding a game keeps the library tidy, and it isn't a lock. A player who picks another profile sees
that profile's games. To keep people out of a profile, [lock it](/docs/lock-a-profile).

## Pick the Steam accounts of a profile

When several people sign in to Steam on the same computer, the library lists the games that each of
them added to Steam. Choose which accounts a profile plays as:

1. On **Profiles**, open the profile's menu and choose **Edit**.
2. Under **Launcher accounts**, tick one or more accounts. **All accounts** shows everyone's games
   again.

The profile's library then holds the games of those accounts, and the games that every account has. A
game that the picked accounts have hidden in Steam stays out. Your own profile has this choice too, and
one profile's choice changes nothing for the others.

- **Launcher accounts** is there once two accounts have signed in to Steam on the host.
- **Games bought on Steam show for every account.** Steam doesn't store on the computer which account
  owns them, so this choice sorts only the games you added to Steam yourself.
- In the console, a game that only some accounts have carries their names. A game that the choice
  leaves out is dimmed.
- **A profile with its own desktop has no such choice.** It signs in to Steam there. From your Steam it
  gets the games you added yourself, of the accounts picked for your profile.

## Limit a profile by age rating

1. On **Profiles**, open the profile's menu and choose **Edit**.
2. Under **Age limit**, pick a rating, for example `PEGI 12`.

The profile's library then holds only games rated up to that limit, on every device, and no other game
can be started as that profile. Your own profile can't have a limit.

- **A game with no rating is held back** until you allow it. So is a game that someone
  [added by hand for this profile](#games-only-one-profile-has), whatever its rating.
- **A game rated by another board counts by its age.** Under `PEGI 12`, a game that has only
  `ESRB E10+` shows, and one that has only `ESRB T` doesn't.

To let one game through, open the profile's library in the console. Games that the limit leaves out
are dimmed there and marked **Held back**. Choose **Allow for Kid** on the game. **No longer allow for
Kid** takes that back. To list all of them, pick **Held back** in the age filter.

Only you can change the limit, in your console. A player can't change it.

### What the limit doesn't cover

- **The desktop.** A game that someone opens on the desktop, or in Steam's own window, starts as
  usual.
- **Other profiles.** A device can still pick another profile. [Lock](/docs/lock-a-profile) the ones
  that shouldn't be opened.
- **Moonlight.** It always shows your own library, without the limit.

## Games only one profile has

A profile with **Own desktop** on a **New account** can also have games that nobody else has. In that
profile's library, click **Add game for Kid** and add a game or a command. It is stored on Kid's
desktop and runs there. In the library it is marked **Only for Kid**.

When you add, change or delete such a game, the console first starts Kid's desktop. This takes about
20 seconds.

You can't add games for a profile on [someone's own account](/docs/own-account), because they would
run as that person. That person can add them [in their own console](#what-a-player-can-change).

## Plugins and automation for one profile

**Plugins** and **Automation** have the same menu in their title. It lists the profiles that have a
desktop of their own.

On Windows, the Steam plugin of such a profile asks once to read that desktop's own Steam folder.
Allow it, or the games that this person added to Steam there stay out of the library.

## What a player can change

A player with a desktop of their own can open their own part of the console there. It is titled
**Your Punktfunk** and asks for no password.

- **On Linux:** open **Punktfunk Settings** in the app menu of that desktop.
- **On Windows:** click Punktfunk's status icon on that desktop, then **Open web console**.

There they can hide games for themselves, add games of their own, and set up plugins and automation
for their desktop. They see no other profile and none of the host's settings.

A player can also hide a game in the app, on a device that is allowed to open their
[locked profile](/docs/lock-a-profile).
