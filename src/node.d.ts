import type {
  FilmChunkInput,
  FilmData,
} from '@gravllift/halo-helpers/src/film-data';
import type { FilmPlayerTeam, MapVariantData } from './index';

export { FilmPlayerTeam, MapVariantData, MapVariantObjective } from './index';

export function parseMapVariant(bytes: ArrayBuffer): Promise<MapVariantData>;

export function parseFilm(chunks: FilmChunkInput[]): Promise<FilmData>;
export function parseFilmWithTeams(
  chunks: FilmChunkInput[],
  players: readonly FilmPlayerTeam[],
): Promise<FilmData>;
