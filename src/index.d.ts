import type {
  FilmChunkInput,
  FilmData,
} from '../../halo-helpers/src/film-data';

export interface FilmPlayerTeam {
  xuid: string;
  team: number;
}

export interface MapVariantObjective {
  modes: string[];
  kind: string;
  position: { x: number; y: number; z?: number | null };
  team?: number;
  shape?: {
    area:
      | { cylinder: { radius: number } }
      | { box: { length: number; width: number } };
    angle: number;
  };
  order?: number;
  object: number;
}

export interface MapVariantData {
  level: string;
  objectives: MapVariantObjective[];
}

export function parseMapVariant(bytes: ArrayBuffer): Promise<MapVariantData>;

export type {
  FilmChunkInput,
  FilmClockData,
  FilmData,
  FilmLevelBoxData,
  FilmLevelData,
  FilmParser,
  FilmPlayerStateData,
  JsonValue,
} from '../../halo-helpers/src/film-data';

export function parseFilm(chunks: FilmChunkInput[]): Promise<FilmData>;
export function parseFilmWithTeams(
  chunks: FilmChunkInput[],
  players: readonly FilmPlayerTeam[],
): Promise<FilmData>;
