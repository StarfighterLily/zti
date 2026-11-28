Final Fanstasy v1.198

Nate Fouts
[Nateman145@hotmail.com]
[AIM: Enter the Mortal]

------------------
Table of Contents:
------------------
1. Installation
2. Storyline
3. Game Play
4. Controls
5. Saving
6. Class Chart
7. Weapons
8. Legendary Weapons
9. Magic
10. Items
11. Enemies
12. Exp
13. Version History
14. To Do List
15. Known Bugs
16. Error Handling
17. Thanks

-------------
Installation:
-------------
If you have an 83+:
Send	FF
	FFdata
	FFIntro
	map1		(main map)
	map2		(city2)
	map3		(cave1)
	map4		(city1)
	map5		(castle1)
	map6		(castle2)
	map7  		(cave2)
	map8		(masmune cave)
	map9		(demolition cave)
	map10		(dark cave)
	map11		(city3)
	map12		(castle3)
	map13.8xp	(cave3)

*** VERY IMPORTANT ***
-if you wish to save make sure that FFdata is unarchived or saving is disabled
-the map files may, and should be archived

--------------
The Storyline:
--------------
	A group of warriors are traveling from a distant land. Their homeland was overthrown by
evil monsters who plan to control the world. The heros begin their quest to search and retrieve
the legendary Excalibur and return home to vanquish those who have slautered their family and
consumed the town. But their journey is ridden with unspeakable evils.

----------
Game play:
----------
*For some reason the program has problems with Ion*
-Start FFintro to view the oppening sequence
-Start FF to begin the game
-Choose to start a new game or continue an already saved game
-Start the journey
-Fight enemies to level up so you can beat the bosses and continue your journey
-Talk to villagers to progresses the storyline
-Visit towns to purchase items and replinish health
-To save visit the inn or use a tent

---------
Controls:
---------
Use the arrow keys to move around.
[2nd] select / bring up menu / board airship / land airship.
[ALPHA]/[DEL] go back.
[Y=] return to main menu.
[MODE] exit game.

-------
Saving:
-------
-the game is automatically saved when you stay in an inn or use a tent
-this is the only way to save your data
-there is only one save slot
-begining a new game will not delete the saved data, however
 if you wish to be able to use the inn/tent and save the data simply archive ffdata

*** VERY IMPORTANT ***
-if you wish to save make sure that FFdata is unarchived or saving is disabled

------------
Class Chart:
------------	----------		--------
Class:		Abilities:		Weapons:
------		----------		--------
Warriors-	*additional armor	Long Sword
 (Fighter)	*additional strength	Masmune
		*additional hp
		*can use all weapons

Mages-		*Can use magic		Wand
 (WhiteMage &	*additional agility	Mage Staff
 BlackMage)				Short Sword
					Thor's Hammer

--------	---------	------
Weapons:	Strength:	Price:
--------	---------	------
 Wand		3		60G	
 Mage Staff	5		105G
 Short Sword	8		177G
 Long Sword	11		255G
 Thor's Hammer	25		696G
 Masmune	50		1800G

------------------		------
Legendary Weapons:		Class:
------------------		------
 Light Scepter	45		White Mage
 Omega Staff	45		Black Mage
 Excalibur	65		Fighter

------		------------				---
Magic:		Description:				Mp:
------		------------				---
White-
 Cure1:		Cures a party member by 30HP		3
 Cure2:		Cures a party member by 100HP		7
 Life:		Revives a dead party member		7
 Heal:		Cures a party member fully		15
 CureAll:	Cures all party members by 110HP	20
 HealAll:	Cures all party members fully		30
 Mp Transfer:	Gives Bl.Mage 30 Mp			35
Black-								Dmg:
 Lit1:		A weak lightning blast on an enemy	3	25
 Fire1:		A weak fire blast on an enemy		4	35
 Lit2:		A powerful lightning blast on an enemy	15	60
 Fire2:		A powerful fire blast on an enemy	16	70
 Blizz:		A blizzard that harms all enemies	20	65
 Quake:		An earthquake that harms all enemies	30	80
 Omega:		???					35	???

------
Items:
------
Potion-		Restores 30HP to a party member
Elixir-		Restores 15MP to a party member
Tent-		Restores all party members HP and MP, saves game
Life-		Revives a dead party member

--------
Enemies:
--------
A table of the enemies can be found at:
http://www.freepgs.com/mortal_god/FFenemies/FFEnemies.html

----
EXP:
----
*Hopefully this will explain what it takes to level up

The equation used is:
Exp needed = 25*(lvl)^2 - 25*(lvl) + 36

lvl is your current level
therefore to get to level 2 it requires 25(1)^2 - 25(1) + 36 = 36 exp
and level 3 requires 86 and so on...

there is a 50 level restriction because exp cannot exceed 2^16

----------------
Version History:
----------------
-v1.198-
moved tiles to map files (allowed for seperate tilesets for each map)
created better looking more 3d-esque tiles
changed maps, completely new dungeons, minor town layout changes
added error messages and error handling for many common problems
added 9 new enemies
extensively tested enemies
gave villagers more meaningful conversations
added mp cost into magic menus
created better looking quake spell

-v1.098- (never released)
updated due to popular demand
redesigned main character sprite to be smaller
created legendary weapons
made weapons limited by class
increased the price on some weapons
decreased the power of some weapons
fixed missing ship problems
as always rewrote a little more old code
removed return cave
added some new maps
created legendary weapons side quests
created better looking blizzard spell
added mp transfer spell
added check for RAM space
began rebalancing enemies

-v1.000-
rewrote old code to reduce space
finished magic usage
finished item usage
allowed for entrance to caves/towns/and castles
finished battle engine (allowed enemies to attack)
finished shop code
finished status menu
added masmune shop
made maps external
added tiles
finished stoyline
finished bosses
added functionality
added finale
added exit from 'new game/continue' menu
fixed boundary problem
extended storyline greatly
split intro into new prog
added new weapons
allowed for running from battle
stared at endless amounts of code :)
oh yeah and... FINISHED THE GAME! maybe there will be more to come

-v0.841-
used tables to reduce space
complete black magic usage and paved way for white magic
updated world map, included all maps (thats why the program is so big)
overall improved code
recreated the start menu to fit the storyline (added that well known hand from FF)
increased number of different tiles used

-v0.513-
started new status menu
included a few new messages
ran out of code space (only allotted ~8000 bytes)
 -possible theories to get around this, (split into seperate programs or convert to flash app)
  so far I haven't been successful in either attempt

-v0.5-
modified battle engine for bosses
enabled 1st boss battle
created single enemy detection
optimized code

-v0.482-
enabled agility check
allowed for player controlled magic attack
detect for no magic
deleted unnecessary code (basicly program is shorter now yet more options were added)
alpha key stuff started

-v0.478-
updated battle engine
enemies only attack in given tiles(wow thats poorly written, basicly a water unit attacks in the
 ocean not on land, same with forest and plains) 
[del] key takes you to main menu

-v0.426-
allowed for saving and loading
ability to view landscape
airship and boat supported
battle engine allows player1(Zeal) to attack
16 enemies available
status screen displays

-----------					-------
To Do List:					Status:
-----------					-------
-Add a couple more enemies 			(more would be nice)
-Add bosses					(complete)
-Complete the storyline				(complete)
-Allow for entry into the castle and town	(complete)
-Allow for magic usage				(no status effects)
-Allow for item usage				(no status effects)
-Allow for equiping of weapons			(complete)
-complete battle engine				(complete)
-Finish new status menu				(complete)
-include shop code				(armor shop not included)
-add mp detection				(complete)
-add more weapons				(complete)
-who knows whats to come

-----------
Known Bugs:
-----------
Do you really think I would release it with any known bugs?
-well ok there are some, if you get attacked while standing on the town, castle or airship
 you fight ocean creatures this hardly ever happens but its a possiblity

-with the new map there are new problems, if you land the airship right next to the ship and get
 directly onto the ship (only happens in the strange shaped land with 1 sea entrance) you are
 unable to get back onto the airship and that land because the airship covers the only open space
 it probably won't happen to you

-The program is incompatable with Ion, it clears the ram when started.
 Its fixable but, I lack both motivation and time to do so.

---------------
Error Handling:
---------------			---------
Message:			Solution:
--------			---------
"Not enough space in RAM"	There was not enough space found in the RAM to open the map files.
				You need to archive some programs *not FFdata* to free RAM space

"Ship is broken"		The ship is broken. (not really an error but oh well)
				To fix the ship, first talk to the king. He is in the castle.
				He will ask you to defeat Garland in return for fixing the ship.

"Zeal cannot use magic"		Your fighter, Zeal, is not magically adept.
				(He can't use the stuff so stop trying). :)

"Cannot use Tent in battle"	You tried to use a tent while fighting and were unsuccessful.
				It would be no fun if you could use them during battle.
				Just be happy I let you use them in dungeons most RPGs don't.

"Wait this is a Boss"		You tried to run from a boss.
				Sorry looks like your going to have to stick it out.

"Could not locate map file!"	The map you just tried to access was not located on your calc.
				Check to see if any map files are missing, a complete list
				is located at the begining of this readme file.
				If all files are present try to locate which file it thinks
				is missing and resend it, or just resend them all.

"Cannot Equip!"			The selected item could not be equipped to the selected player.
				A complete list of who can use which weapons is listed in the
				Weapons section of this readme.

If you recieve any of these errors, or any I forgot to document, and are not sure if you should
have recieved it. Feel free to E-mail me with the exact error and the location of each of the
FF files. By that I mean are they archived or unarchived. I would also like to know where your
character was on the map when you recieved the error. Thanks for your support.

-------
Thanks:
-------
-SquareSoftTM (now SQUARE ENIX CO., LTD), without whom life would not exist. Nor would this game.
-All the programmers for doing what they do and making me strive for the the best program possible.
-Everyone out there with their sources open wide, how could I learn more without you?
-TiCalc.org for keeping me abrupt on the TI community.
-Everyone at Maxcoderz for their great input
-My brother for always saying "that's not good enough"

-----------
Neat Stuff:
-----------
-If you need a little help getting through the dark cave then maybe this will help
-http://www.freepgs.com/mortal_god/dark1.bmp