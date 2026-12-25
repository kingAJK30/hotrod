# One endless chat, divided by subject

Separate conversations make people decide where a message belongs before they write it. Hotrod has a single chat instead. Before each task the model is asked whether the message goes on with the current subject, and a new subject gets a name, which clients show as a bookmark. Messages are only ever added at the end, also when an old subject is taken up again.

The model sees the last messages of one subject, not the whole chat, because its context is limited and old matters distract it. For anything else it has a tool that searches the chat.

On made-up chats the model judged 88 of 88 plain messages correctly and 25 of 28 hard ones, without the prompt being adjusted to them. All three mistakes were on the side of staying with the subject. It takes about 0.4 seconds, and the model server keeps the main prompt cached meanwhile.

## Considered

- **A bookmark after a long break:** needs no model, but "now commit it" the next morning is the same subject, and two subjects a minute apart are not.
- **Comparing messages by meaning:** follow-ups such as "and the other one?" resemble nothing.

## Consequences

- "Yes for this conversation" would never end, so it became "yes for this subject". Fixed code ends it when another subject comes in between, after an hour of quiet, when the user changes the bookmarks, and when the service stops. If the model wrongly stays with a subject, such a yes can reach into the next one, but never further than the folder, project or command it was given for.
- What Hotrod made itself also only counts as its own within the subject.
- If the model gives no usable answer, the subject stays the same. The user can add, remove and rename bookmarks.
- Clearing the action log no longer clears what was said. Deleting a subject deletes both.
