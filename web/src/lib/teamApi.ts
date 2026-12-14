import { call } from './api';

export type TeamRole = 'none' | 'read' | 'write' | 'moderate';

export interface TeamInfo {
  enabled: boolean;
  name: string;
  role: TeamRole;
  can_propose: boolean;
  can_moderate: boolean;
  counts: {
    entries: number;
    terms: number;
    notes: number;
    files: number;
    files_bytes: number;
    reviews?: number;
  };
}

export interface TeamFile {
  sha256: string;
  name: string;
  mime: string;
  size: number;
  check?: 'ok' | 'secret' | 'pending' | 'unverified';
}

export interface TeamReview {
  id: string;
  type: 'team_review';
  status: string;
  reason: string | null;
  basis: string[];
  targets: { ref: string; rev: number }[];
  author_kind: string;
  author: string | null;
  created_at: string;
  payload?: {
    proposal?: string;
    proposer?: string;
    confirmed_by?: string;
    snapshot?: { title?: string; text?: string };
    path?: string;
    contradicts?: string[];
    supersedes?: string;
    files?: TeamFile[];
  };
  files?: TeamFile[];
  decision_note?: string | null;
  result_ref?: string | null;
}

export interface AdminTeam {
  rev: number;
  enabled: boolean;
  name: string;
  default_role: TeamRole;
  review_all: boolean;
}

export interface TeamMember {
  user: string;
  name: string;
  role: TeamRole;
  explicit: boolean;
}

export const teamInfo = () => call<TeamInfo>('GET', 'team');
export const listTeamReviews = (status = 'proposed') =>
  call<{ reviews: TeamReview[] }>('GET', `team/reviews?status=${encodeURIComponent(status)}&limit=200`);
export const getTeamReview = (id: string) => call<TeamReview>('GET', `team/reviews/${encodeURIComponent(id)}`);
export const decideTeamReview = (
  id: string,
  body: {
    action: 'publish' | 'replace' | 'merge' | 'append' | 'decline';
    target?: string;
    targets?: string[];
    text?: string;
    link?: 'contradicts' | 'relates_to';
    note?: string;
  },
) => call<{ review: TeamReview; state: string; result_ref: string | null }>('POST', `team/reviews/${encodeURIComponent(id)}/decide`, body);
export const returnTeamCopy = (ref: string, reason: string) =>
  call<{ ref: string; state: string }>('POST', 'team/return', { ref, reason });

export const adminTeam = () => call<AdminTeam>('GET', 'admin/team');
export const patchAdminTeam = (body: Omit<AdminTeam, 'rev'> & { rev: number }) =>
  call<AdminTeam>('PATCH', 'admin/team', body);
export const teamMembers = () => call<{ members: TeamMember[] }>('GET', 'admin/team/members');
export const setTeamMember = (user: string, role: TeamRole) =>
  call<{ user: string; role: TeamRole }>('PUT', `admin/team/members/${encodeURIComponent(user)}`, { role });

export const reviewFileUrl = (review: string, file: TeamFile) =>
  `api/v1/team/reviews/${encodeURIComponent(review)}/files/${encodeURIComponent(file.sha256)}/${encodeURIComponent(file.name)}`;

export const shareTeam = (source: string, reason: string, confirm = false, ack_unverified: string[] = []) =>
  call<{ proposal: string; status: string; state?: string; result_ref?: string }>('POST', 'proposals', {
    type: 'team',
    source,
    reason,
    ...(confirm ? { confirm: true } : {}),
    ...(ack_unverified.length ? { ack_unverified } : {}),
  });
