export const FURBY_FIRST_SYLLABLES = [
  "Ah", "Bee", "Dah", "Dee", "Doo", "Kah", "Koh",
  "May", "Nah", "Noh", "Tah", "Tay", "Toh",
];

export const FURBY_SECOND_SYLLABLES = [
  "Bay", "Boh", "Boo", "Dah", "Doh", "Doo", "Kah", "Koh", "Tah", "Toh",
];

export function getFurbyNames(): { id: number; name: string }[] {
  const names: { id: number; name: string }[] = [];
  let id = 0;
  for (const first of FURBY_FIRST_SYLLABLES) {
    for (const second of FURBY_SECOND_SYLLABLES) {
      if (first === "Tay" && second === "Tah") continue; // skipped in Furby Connect ROM
      names.push({ id, name: `${first}-${second}` });
      id++;
    }
  }
  return names;
}

export const PERSONALITIES: { label: string; action: [number, number, number, number] }[] = [
  { label: "DJ", action: [74, 0, 0, 0] },
  { label: "Princess", action: [74, 0, 1, 0] },
  { label: "Ninja", action: [74, 0, 2, 0] },
  { label: "Pirate", action: [74, 0, 3, 0] },
  { label: "Popstar", action: [74, 0, 4, 0] },
  { label: "Cat", action: [74, 0, 5, 0] },
];

export const QUICK_ACTIONS: { label: string; action: [number, number, number, number] }[] = [
  { label: "Legendary!", action: [39, 3, 8, 1] },
  { label: "Nice", action: [39, 4, 6, 1] },
  { label: "Hey, hey", action: [39, 3, 1, 1] },
  { label: "Sing", action: [17, 0, 0, 0] },
  { label: "Fart / Burp", action: [7, 0, 0, 0] },
  { label: "Wake Up", action: [27, 0, 0, 0] },
  { label: "Sleepy", action: [28, 0, 0, 0] },
  { label: "Note Do", action: [71, 0, 0, 0] },
  { label: "Note Re", action: [71, 0, 1, 0] },
  { label: "Note Mi", action: [71, 0, 2, 0] },
];
