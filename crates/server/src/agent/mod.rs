//! The agent player's parts below the mind: what a skill asks of the body
//! ([`intent`]), the hands that turn it into input at a person's speed
//! ([`hands`]), what its eyes and ears know of other bodies ([`tracks`]),
//! what a player knows of the game's rules ([`wiki`]), the legs that find
//! a way somewhere ([`route`]) and the long way round what it cannot see
//! past ([`far`]), the reflex that answers a fight
//! ([`combat`]), where a shot must go to land ([`aim`]), somewhere to
//! hide from one ([`cover`]), what goes on the belt for it ([`loadout`]),
//! its bags and the walk back to what it dropped ([`home`]), where it
//! would build ([`site`]), the building ([`build`]), living in it
//! ([`stash`]), the code on its locks ([`lock`]), loot runs to barrels and
//! crates ([`loot`]), what the next milestone comes down to ([`plan`]), and
//! cooking its meat and recycling and researching at ovens ([`oven`]),
//! defending home and mending it ([`defend`]), raiding other people's
//! bases its eyes found ([`raid`]), working a teammate's doors
//! ([`doors`]), living in the team's base ([`supply`]), trading at THE
//! GATE and feeding the works ([`gate`]), and the ancients' stones and
//! locks and the ziggurat's card doors ([`lore`]), and the plain words a
//! teammate types that the scripted policy takes as orders ([`orders`]),
//! the watchdog that ends a goal whose body will not move ([`wedge`]), and
//! the stairs between a base's floors ([`floors`]), and the clan it may
//! belong to: its crew, its job in it and its guild ([`society`]), and the
//! crew's vending machine ([`shop`]), and what a goal that came to
//! nothing looked like, for a bug report ([`trace`]). [`greet`] is what it
//! says to a person it does not know, [`crown`] its part in the last day,
//! [`news`] what the island was told, [`convoy`] a convoy walked in or waited
//! for, [`claim`] a crate everybody was told of, and [`outing`] when the
//! scripted policy goes out for either or stays in.
//! `explorer.rs` stays the orchestrator; these modules never drain
//! `ClientCore`'s event rings — `Survivor::event_with` is the one reader
//! and hands them facts.
//!
//! Everything under here is held to the agent walls
//! (`tests/agent_walls.rs`): human verbs and buttons only, no server-side
//! state by name, and nothing allocated on the frame path.

pub mod aim;
pub mod build;
pub mod claim;
pub mod combat;
pub mod company;
pub mod convoy;
pub mod cover;
pub mod crown;
pub mod defend;
pub mod doors;
pub mod far;
pub mod floors;
pub mod gate;
pub mod greet;
pub mod hands;
pub mod home;
pub mod intent;
pub mod ladder;
pub mod loadout;
pub mod lock;
pub mod loot;
pub mod lore;
pub mod news;
pub mod orders;
pub mod outing;
pub mod oven;
pub mod plan;
pub mod raid;
pub mod route;
pub mod shop;
pub mod site;
pub mod society;
pub mod stash;
pub mod supply;
pub mod trace;
pub mod tracks;
pub mod voices;
pub mod wedge;
pub mod wiki;
