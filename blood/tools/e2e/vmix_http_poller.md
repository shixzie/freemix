# vMix HTTP API client (clean room)

`vmix_http_poller.py` acts like a button-panel controller: it polls `GET /api`,
keeps lamp state from the XML and sends functions. It was written from vMix's
public pages only, without sight of any program it may be used to test.

**`fake_vmix.py` is the author's own fake.** It comes from the same reading of
the same pages, so passing against it proves only that the client works as
intended. The client has never been run against real vMix.

## Running it

Python 3, standard library only.

```
python3 vmix_http_poller.py --url http://HOST:8088 --seconds 10
python3 vmix_http_poller.py --url http://HOST:8088 send Fade --input 2 --duration 1000
python3 vmix_http_poller.py --url http://HOST:8088 selftest
python3 fake_vmix.py check          # the client against every mode of the fake
python3 fake_vmix.py serve --port 8088 --mode normal
```

| Option | Meaning |
| --- | --- |
| `--interval MS` | time between polls, default 100 |
| `--seconds N` | stop polling after N seconds; without it, until Ctrl-C |
| `--user`, `--password` | HTTP Basic login |
| `--header "Name: value"` | extra header, repeatable |
| `--json` | machine-readable output |
| `--timeout MS` | limit for one HTTP answer, default 2000 |
| `--wait MS` | selftest: limit for a result to appear, default 3000 |
| `--strict` | selftest: warnings about the document fail too |

Exit status: 0 good, 1 something failed, 2 usage, 3 refused (401 or 403) and
nothing else failed.

**`selftest` operates the switcher.** It changes program, preview, one empty
overlay channel, fade to black and one title text, then puts them back. Do not
run it on a live show. It never starts a recording, stream or external output,
so the recording lamp is read but never exercised.

## Results of a step

- PASS: the function answered 200 **and** the state document showed the result
  in time. Each step first makes sure the result is not already showing.
- FAIL: the reason gives expected and found.
- REFUSED: the server answered 401 or 403; the exact status and body are shown.
- SKIP: the server offers nothing to try it on, such as no title input.

Findings about the document have two levels. An **error** contradicts vMix's
published documentation. A **warning** departs only from what real vMix output
has been seen to contain, or from a rule the documentation does not state.

## What it relies on

API = <https://www.vmix.com/help29/DeveloperAPI.html>,
Functions = <https://www.vmix.com/help29/ShortcutFunctionReference.html>

| Behaviour | Source | What it says |
| --- | --- | --- |
| `GET /api/?Function=...` | API | example `http://127.0.0.1:8088/api/?Function=Fade&Duration=1000` |
| No parameters gives the state | API | "If all parameters are left blank the API will return state information in XML format." |
| Duration | API | for a transition, "a time in milliseconds" |
| Input by number | API | "By number starting from 1. 0 can be used for Preview and -1 for Active." |
| Input by title | API | "case sensitive, and requires the full title name including spaces" |
| Input by key | API | "A GUID can be used to specify an exact input", found in the key attribute |
| Text field choice | API | SelectedName names the field, GT names end in `.Text`; SelectedIndex starts from 0 |
| Status codes | API | success returns "the standard 200 response code", an error "the standard 500 error code" |
| Elements and attributes | API | the example document; details below |
| `active` is program, `overlay` holds an input number | API | "Input 2 is active and Input 1 is currently running as Overlay 2" |
| Any transition name is a function | Functions | the names "exactly match the transition names in vMix user interface" |
| `PreviewInput` | Functions | "Send to Preview the selected Input" |
| `OverlayInput1In`, `OverlayInput1Out` | Functions | "Transition In to Overlay1 with selected Input", "Transition Out Overlay1"; channels 1 to 8 listed |
| `FadeToBlack` | Functions | "Toggle FTB On/Off" |
| `SetText` | Functions | "Change Text in Title according to Value parameter" |
| Cut swaps the two | <https://www.vmix.com/help29/Cut.html> | "instantly swaps the Preview Window with the Output Window" |
| Fade swaps the two | <https://www.vmix.com/help29/GettingStarted.html> | "The Preview Window swaps with the Output Window whenever you select the Cut, Fade or Transition buttons" |
| URL encoding | <https://www.vmix.com/help29/TCPAPI.html> | the query string "exactly matches" the HTTP API; "Standard URL escape/encoding characters should be used" |
| Password | <https://www.vmix.com/help29/WebController.html> | "If password is blank, no login will be required" |
| Audio values | <https://www.vmix.com/knowledgebase/article.aspx/144/vmix-api-audio-levels> | meters are "Amplitude 0-1", volumes "Amplitude 0-100" |

From the example document, treated as errors when missing or malformed:
`version`; `inputs/input` with key, number, type, title, state, position,
duration, loop; `text` with index and name; nested `overlay` with index and key;
`overlays` 1 to 6; `preview`; `active`; `fadeToBlack`; four `transitions` with
number, effect, duration; `recording`, `external`, `streaming`, `playList`,
`multiCorder`. Booleans are exactly `True` or `False`.

## What the documentation leaves open, and what is assumed

1. **The example is from version 11.** The version 29 page still prints it. It
   has no `edition`, `fullscreen`, `audio` or overlays 7 and 8. Their form comes
   from a user's vMix 24 output on the
   [vMix forum](https://forums.vmix.com/posts/t25400-SOLVED---Questions-about-DynamicInputs-and-DynamicValues-implementation-in-v24)
   and a vMix 23 sample in a Stream Deck plugin's
   [README](https://github.com/congoblue/streamdeck-vmix-api). Missing ones are
   warnings; an unreadable value inside one is an error.
2. **`muted` and `selectedIndex` on inputs.** In the example, but absent from the
   vMix 24 colour inputs. Neither is required.
3. **HTTP Basic.** The help pages never name the login scheme. A forum user says
   it is [HTTP Basic](https://forums.vmix.com/posts/t25023-API---Security).
4. **What a refusal looks like.** Not documented. 401 and 403 count as REFUSED.
5. **Unknown function.** Taken to be "an error", so 500 is expected and anything
   else fails. Users report the text
   ["No suitable Function could be found."](https://forums.vmix.com/posts/t18903-fighting-with-API-again),
   without the status. The body is reported, not judged.
6. **Unknown input.** Users report
   [a success message](https://forums.vmix.com/posts/t28914-Web-API-SetText-doesn-t-work),
   and vMix staff said in 2014 that it
   ["will default to Preview"](https://forums.vmix.com/posts/t2017-API-question).
   So 200 and 500 both pass if the state stays the same; other statuses fail.
   The test sends `PreviewInput`, which that fallback makes harmless, so the
   test cannot tell a fallback from an ignored request.
7. **When a fade shows in the document.** Not said whether `active` changes at the
   start or the end. Either passes; the result must hold until the fade is over.
8. **Overlay and fade-to-black transitions.** Their length is not in the document.
   The next function may be sent while one is still running.
9. **Previewing the input on program.** Assumed allowed. It is needed with only
   two inputs, where preview otherwise never changes.
10. **State names.** Only `Paused` is documented. `Running` and `Completed` are
    accepted too; others give a warning.
11. **Input text.** The example repeats the title inside `<input>`. A difference
    is a warning.
12. **Content type.** Not documented. Anything without "xml" is a warning.
13. **`/api` or `/api/`.** The documented URLs use `/api/` with a query. State is
    polled at `/api`, as controllers do; one redirect on the same server is
    followed.
14. **Spaces.** Sent as `%20`, never `+`.
15. **Titles that are numbers or duplicates.** Precedence is not documented, so
    the title step avoids them.

## Pages that could not be reached

- `https://www.vmix.com/help29/HTTPWebAPI.html` and
  `https://www.vmix.com/help29/ShortcutsTriggersActivators.html` redirect without
  end. Both addresses were guesses; the first topic is at `DeveloperAPI.html`.
- No separate page for the XML state document was found. It is described only by
  the example on the API page.

## Independence

No existing client's source was opened or copied. Web search results did show
excerpts of field lists from two open-source clients (one Go, one Rust) and one
plugin README. Two things here overlap with them: the README's sample output
(item 1) and the state name `Completed` (item 10), which has no vMix page behind it.
