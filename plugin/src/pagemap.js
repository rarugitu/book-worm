"use strict";

// The page map (PRD §5, §12.4): for each text frame, its story, the
// character range it shows and its page; for each story, the character
// index where each paragraph starts. IDML records no pages for text, so
// the agent combines this map with the IDML to give paragraphs pages.
//
// Assumed InDesign DOM behaviour, checked by spike S2: a Text object's
// `index` is its first character's position in the story, and
// `textContainers` lists a story's frames in thread order.

const FORMAT = "bookworm.pagemap/1";

// IDML names objects "u" followed by their id in hexadecimal.
function idmlId(id) {
  return `u${Number(id).toString(16)}`;
}

// The items of an InDesign collection, one DOM call each.
function items(collection) {
  const list = [];
  for (let i = 0; i < collection.length; i += 1) {
    list.push(collection.item(i));
  }
  return list;
}

function pageName(frame) {
  const page = frame.parentPage;
  // No page: the frame sits on the pasteboard.
  return page && page.isValid !== false ? page.name : null;
}

function paragraphStarts(story) {
  const paragraphs = story.paragraphs;
  if (paragraphs.length === 0) {
    return [];
  }
  // One DOM call for the whole story where InDesign allows it.
  if (typeof paragraphs.everyItem === "function") {
    const all = paragraphs.everyItem().index;
    if (Array.isArray(all)) {
      return all;
    }
  }
  return items(paragraphs).map((paragraph) => paragraph.index);
}

function frameEntry(frame) {
  const characters = frame.characters;
  const empty = !characters || characters.length === 0;
  return {
    frame: idmlId(frame.id),
    page: pageName(frame),
    start: empty ? null : characters.firstItem().index,
    end: empty ? null : characters.lastItem().index,
  };
}

function buildPageMap(document) {
  const stories = {};
  for (const story of items(document.stories)) {
    stories[idmlId(story.id)] = {
      paragraphStarts: paragraphStarts(story),
      frames: items(story.textContainers).map(frameEntry),
    };
  }
  return { format: FORMAT, document: document.name, pages: document.pages.length, stories };
}

module.exports = { FORMAT, idmlId, items, buildPageMap };
